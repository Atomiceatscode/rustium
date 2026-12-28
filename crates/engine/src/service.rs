//! Service workers (W3C Service Workers): scripts that stand between pages and
//! the network. Pages, workers and the threads that load things all have to do
//! with them, so what is registered is kept in one place for the whole
//! program, and in logs for the next time (`saved.rs`). The boot code has the objects that scripts
//! see (`6-service.js`), which hear of every change by lists of values that
//! start with what they are about.

use crate::core::{Core, Shared};
use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::js::{self, checkpoint, core, js};
use crate::policy::Rules;
use crate::saved::Log;
use rustium_gate::{keep, packs};
use rustium_net::At;
use crate::post::{Address, Item};
use crate::worker::{self, Side};
use crate::script;
use rustium_js::heap::Value;
use rustium_js::vm::Vm;
use rustium_net::{mime_essence, CacheMode, Headers, Request, Response};
use rustium_url::Url;
use std::collections::VecDeque;
use rustium_dom::quick::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a worker without anything to do goes on.
const IDLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Parsed,
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}
impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Parsed => "parsed",
            Phase::Installing => "installing",
            Phase::Installed => "installed",
            Phase::Activating => "activating",
            Phase::Activated => "activated",
            Phase::Redundant => "redundant",
        }
    }
}

/// What a worker says to a request.
pub(crate) enum Answer {
    /// The network is to answer.
    Pass,
    Fail,
    /// A response as the boot code writes it (`packResponse`).
    Give(Vec<Item>),
}
type Answering = Box<dyn FnOnce(Answer) + Send>;
type Done = Box<dyn FnOnce(bool) + Send>;
type Making = Box<dyn FnOnce(u64) -> Vec<Item> + Send>;
/// What is to be done when nobody has the lock any more.
type Later = Vec<Box<dyn FnOnce() + Send>>;

/// The scripts of a worker by address. They stay what they were when it was
/// installed.
#[derive(Default)]
pub(crate) struct Scripts {
    pub all: Mutex<HashMap<String, Response>>,
    pub frozen: AtomicBool,
}
impl Scripts {
    fn list(&self) -> MutexGuard<'_, HashMap<String, Response>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// A script that is known, or an error if no more can come.
    pub fn get(&self, url: &Url) -> Option<Result<Response, String>> {
        match self.list().get(&url.without_fragment().to_string()) {
            Some(r) => Some(Ok(r.clone())),
            None if self.frozen.load(Ordering::Relaxed) => Some(Err("the worker is installed without this script".into())),
            None => None,
        }
    }
    pub fn put(&self, url: &Url, r: &Response) {
        self.list().insert(url.without_fragment().to_string(), r.clone());
    }
}

struct Registration {
    id: u64,
    origin: String,
    scope: String,
    /// `imports`, `all` or `none`.
    via_cache: String,
    installing: Option<u64>,
    waiting: Option<u64>,
    active: Option<u64>,
    /// It is no longer registered, but some pages still use its worker.
    gone: bool,
    preload: bool,
    preload_header: String,
    checking: bool,
    /// What scripts have asked for that outlives its workers, by name.
    notes: HashMap<String, String>,
    /// Lives as long as the cookies are listened to that it wants to know of.
    cookies: Option<Arc<()>>,
}
impl Registration {
    fn newest(&self) -> Option<u64> {
        self.installing.or(self.waiting).or(self.active)
    }
}

struct Running {
    number: u64,
    address: Address,
    kill: Arc<AtomicBool>,
    wake: Sender<Reply>,
}

struct Worker {
    registration: u64,
    origin: String,
    url: Url,
    module: bool,
    phase: Phase,
    scripts: Arc<Scripts>,
    fetcher: Fetcher,
    referrer: Url,
    owner: Address,
    /// Whether it listens for `fetch` events.
    fetches: bool,
    skips: bool,
    run: Option<Running>,
    /// Events that wait until it is activated.
    held: Vec<(Making, Option<Answering>, Option<Done>)>,
}

/// An event that a worker is busy with.
struct Event {
    worker: u64,
    run: u64,
    answer: Option<Answering>,
    done: Option<Done>,
}

/// A page or worker that requests come from.
struct Client {
    id: String,
    address: Address,
    origin: String,
    url: String,
    /// `window`, `worker` or `sharedworker`.
    kind: &'static str,
    /// `top-level`, `nested`, `auxiliary` or `none`.
    frame: &'static str,
    ancestors: Vec<String>,
    controller: Option<u64>,
    /// The address that decides whose worker it can have: that of who made
    /// it, if it has none of its own.
    place: String,
    /// Requests for `ready`.
    ready: Vec<f64>,
    order: u64,
    /// When it had the focus last.
    focused: u64,
}

type Work = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    registrations: Vec<Registration>,
    workers: HashMap<u64, Worker>,
    clients: HashMap<LoadId, Client>,
    /// For documents that are on their way: their worker and number.
    reserved: HashMap<LoadId, (Option<u64>, String, String)>,
    /// Documents that are loaded without workers.
    apart: HashSet<LoadId>,
    /// Those that are loaded again, and those that the history leads back to.
    ways: HashMap<LoadId, (bool, bool)>,
    /// Clients that a worker has sent elsewhere, and who waits for that.
    sent: HashMap<LoadId, Asked>,
    events: HashMap<u64, Event>,
    /// What is to be done for a scope, one after the other.
    queues: HashMap<(String, String), VecDeque<Work>>,
    last: u64,
}

/// Whether there has ever been a registration.
static ANY: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, State> {
    static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}
fn finish(later: Later) {
    later.into_iter().for_each(|f| f());
}

fn word(s: impl AsRef<str>) -> Item {
    let s = s.as_ref();
    if s.chars().all(|c| (c as u32) < 256) {
        Item::Latin(s.chars().map(|c| c as u8).collect())
    } else {
        Item::Text(s.encode_utf16().collect())
    }
}
fn num(n: u64) -> Item {
    Item::Num(n as f64)
}
fn text_of(i: &Item) -> String {
    match i {
        Item::Latin(b) => b.iter().map(|&b| b as char).collect(),
        Item::Text(u) => String::from_utf16_lossy(u),
        _ => String::new(),
    }
}
fn number_of(i: Option<&Item>) -> f64 {
    if let Some(Item::Num(n)) = i { *n } else { 0.0 }
}
fn new_id() -> String {
    let mut b = [0u8; 16];
    let _ = aws_lc_rs::rand::fill(&mut b);
    (b[6], b[8]) = (b[6] & 0x0f | 0x40, b[8] & 0x3f | 0x80);
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Whether service workers can have to do with an address.
fn is_fit(url: &Url) -> bool {
    matches!(url.scheme.as_str(), "http" | "https") && rustium_net::is_trustworthy(url)
}

/// A registration as it is stored, with its active worker.
struct Kept {
    scope: String,
    via_cache: String,
    preload: bool,
    preload_header: String,
    notes: Vec<(String, String)>,
    url: At,
    referrer: At,
    module: bool,
    fetches: bool,
    scripts: Vec<(String, Response)>,
}
packs!(Kept { scope, via_cache, preload, preload_header, notes, url, referrer, module, fetches, scripts });

/// Finds the registrations that were stored earlier, for all origins that this
/// process can have.
pub fn wake(fetcher: &Fetcher) {
    let mut s = state();
    for name in if keep::is_on() { keep::list("service\t") } else { Vec::new() } {
        let Some(origin) = name.split('\t').nth(1).map(str::to_string) else { continue };
        let Some((_, all)) = Log::open::<Kept>(name) else { return };
        for k in all {
            ANY.store(true, Ordering::Relaxed);
            let (id, worker) = (s.fresh(), s.fresh());
            let scripts = Scripts { all: Mutex::new(k.scripts.into_iter().collect()), frozen: AtomicBool::new(true) };
            s.workers.insert(worker, Worker {
                registration: id,
                origin: origin.clone(),
                url: k.url.0,
                module: k.module,
                phase: Phase::Activated,
                scripts: Arc::new(scripts),
                fetcher: fetcher.clone(),
                referrer: k.referrer.0,
                owner: Address { deliver: fetcher.deliver(), load: LoadId(0) },
                fetches: k.fetches,
                skips: false,
                run: None,
                held: Vec::new(),
            });
            s.registrations.push(Registration {
                id,
                origin: origin.clone(),
                scope: k.scope,
                via_cache: k.via_cache,
                installing: None,
                waiting: None,
                active: Some(worker),
                gone: false,
                preload: k.preload,
                preload_header: k.preload_header,
                checking: false,
                notes: k.notes.into_iter().collect(),
                cookies: None,
            });
        }
    }
}

impl State {
    /// Stores the registrations of an origin, in place of what is there.
    fn save(&self, origin: &str) {
        let Some(mut l) = Log::new(format!("service\t{origin}")) else { return };
        let kept = |r: &Registration| {
            let w = self.workers.get(&r.active?).filter(|w| w.phase == Phase::Activated)?;
            Some(rustium_gate::pack(&Kept {
                scope: r.scope.clone(),
                via_cache: r.via_cache.clone(),
                preload: r.preload,
                preload_header: r.preload_header.clone(),
                notes: r.notes.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                url: At(w.url.clone()),
                referrer: At(w.referrer.clone()),
                module: w.module,
                fetches: w.fetches,
                scripts: w.scripts.list().iter().map(|(u, r)| (u.clone(), r.clone())).collect(),
            }))
        };
        let all: Vec<Vec<u8>> = self.registrations.iter().filter(|r| !r.gone && r.origin == origin).filter_map(kept).collect();
        if all.is_empty() { l.remove() } else { l.renew(all) }
    }
    fn fresh(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
    fn registration(&mut self, id: u64) -> Option<&mut Registration> {
        self.registrations.iter_mut().find(|r| r.id == id)
    }
    /// The registration that an address belongs to: the one with the longest
    /// scope. `origin` says where that has its storage.
    fn matching(&self, origin: &str, url: &str) -> Option<&Registration> {
        let url = url.split('#').next().unwrap_or(url);
        self.registrations.iter().filter(|r| !r.gone && r.origin == origin && url.starts_with(&r.scope)).max_by_key(|r| r.scope.len())
    }

    fn worker_items(&self, id: Option<u64>) -> Vec<Item> {
        match id.and_then(|id| Some((id, self.workers.get(&id)?))) {
            Some((id, w)) => vec![num(id), word(w.url.to_string()), word(w.phase.name())],
            None => vec![Item::Null],
        }
    }
    fn items(&self, r: &Registration) -> Vec<Item> {
        let mut l = vec![num(r.id), word(&r.scope), word(&r.via_cache)];
        for w in [r.installing, r.waiting, r.active] {
            l.extend(self.worker_items(w));
        }
        l
    }
    fn broadcast(&self, origin: &str, items: Vec<Item>) {
        let clients = self.clients.values().filter(|c| c.origin == origin).map(|c| &c.address);
        let workers = self.workers.values().filter(|w| w.origin == origin).filter_map(|w| Some(&w.run.as_ref()?.address));
        for a in clients.chain(workers) {
            a.send(Kind::Service, Payload::News(items.clone()));
        }
    }
    fn tell_registration(&mut self, id: u64) {
        let Some(r) = self.registrations.iter().find(|r| r.id == id) else { return };
        let mut l = vec![word("registration")];
        l.extend(self.items(r));
        self.broadcast(&r.origin, l);
    }
    fn set_phase(&mut self, id: u64, phase: Phase) {
        let Some(w) = self.workers.get_mut(&id).filter(|w| w.phase != phase) else { return };
        w.phase = phase;
        let origin = w.origin.clone();
        self.broadcast(&origin, vec![word("state"), num(id), word(phase.name())]);
    }
    fn is_busy(&self, worker: u64) -> bool {
        self.events.values().any(|e| e.worker == worker)
    }
    /// Ends the thread of a worker.
    fn stop(&mut self, id: u64) {
        if let Some(r) = self.workers.get_mut(&id).and_then(|w| w.run.take()) {
            r.kill.store(true, Ordering::Relaxed);
            let _ = r.wake.send(Reply { load: LoadId(0), kind: Kind::Wake, result: Ok(Payload::Nothing) });
        }
    }
    fn retire(&mut self, id: u64) -> Later {
        self.set_phase(id, Phase::Redundant);
        let held = self.workers.get_mut(&id).map(|w| std::mem::take(&mut w.held)).unwrap_or_default();
        if !self.is_busy(id) {
            self.stop(id);
        }
        held.into_iter().map(|(_, a, d)| undone(a, d)).collect()
    }

    /// Sends an event to a worker, which starts for it if need be.
    fn send_event(&mut self, id: u64, make: Making, answer: Option<Answering>, done: Option<Done>) -> Later {
        let Some(w) = self.workers.get_mut(&id).filter(|w| w.phase != Phase::Redundant) else { return vec![undone(answer, done)] };
        if w.phase == Phase::Activating && answer.is_some() {
            w.held.push((make, answer, done));
            return Vec::new();
        }
        if w.run.is_none() {
            self.start(id, None);
        }
        let event = self.fresh();
        let Some(run) = self.workers.get(&id).and_then(|w| w.run.as_ref()) else { return vec![undone(answer, done)] };
        run.address.send(Kind::Service, Payload::News(make(event)));
        let run = run.number;
        self.events.insert(event, Event { worker: id, run, answer, done });
        Vec::new()
    }

    /// Starts the thread of a worker.
    fn start(&mut self, id: u64, told: Option<Sender<Result<(), String>>>) {
        let number = self.fresh();
        let Some(w) = self.workers.get_mut(&id) else { return };
        let (tx, rx) = channel::<Reply>();
        let kill = Arc::new(AtomicBool::new(false));
        let (to, wake) = (tx.clone(), tx);
        let deliver: crate::fetcher::Deliver = Arc::new(move |r| drop(to.send(r)));
        let address = Address { deliver, load: LoadId(0) };
        w.run = Some(Running { number, address: address.clone(), kill: kill.clone(), wake });
        let Some(Ok(code)) = w.scripts.get(&w.url) else { return };
        let mut fetcher = w.fetcher.clone();
        fetcher.scripts = Some(w.scripts.clone());
        fetcher.set_deliver(address.deliver.clone());
        let life = Life { id, number, url: w.url.clone(), code, module: w.module, origin: w.origin.clone(), fetcher, kill, owner: w.owner.clone(), told };
        let work = move || {
            let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| live(life, &rx)));
            if ok.is_err() {
                eprintln!("rustium: a service worker crashed");
            }
            over(id, number);
        };
        if std::thread::Builder::new().name("service worker".into()).stack_size(worker::STACK).spawn(work).is_err() {
            w.run = None;
        }
    }

    /// Lets the worker that waits take over if nobody needs the old one any
    /// more, and forgets registrations that nobody needs.
    fn look(&mut self, id: u64) -> Later {
        let Some(r) = self.registrations.iter().find(|r| r.id == id) else { return Vec::new() };
        let used = r.active.is_some_and(|a| self.clients.values().any(|c| c.controller == Some(a)));
        let busy = r.active.is_some_and(|a| self.is_busy(a));
        if r.gone {
            if used || busy || r.waiting.or(r.installing).is_some_and(|w| self.is_busy(w)) {
                return Vec::new();
            }
            return self.clear(id);
        }
        let Some(new) = r.waiting else { return Vec::new() };
        let skips = self.workers.get(&new).is_some_and(|w| w.skips);
        let activating = r.active.and_then(|a| self.workers.get(&a)).is_some_and(|w| w.phase == Phase::Activating);
        if activating || r.active.is_some() && (busy || used && !skips) {
            return Vec::new();
        }
        self.activate(id, new)
    }
    fn clear(&mut self, id: u64) -> Later {
        let Some(r) = self.registration(id) else { return Vec::new() };
        let origin = r.origin.clone();
        let all = [r.installing.take(), r.waiting.take(), r.active.take()];
        self.tell_registration(id);
        self.registrations.retain(|r| r.id != id);
        self.save(&origin);
        all.into_iter().flatten().flat_map(|w| self.retire(w)).collect()
    }

    fn activate(&mut self, id: u64, new: u64) -> Later {
        let Some(r) = self.registration(id) else { return Vec::new() };
        let old = r.active.replace(new);
        r.waiting = None;
        let mut later = old.map(|o| self.retire(o)).unwrap_or_default();
        self.tell_registration(id);
        self.set_phase(new, Phase::Activating);
        let mut ready = Vec::new();
        for (load, c) in &self.clients {
            if !c.ready.is_empty() && self.matching(&c.origin, &c.place).is_some_and(|r| r.id == id) {
                ready.push(*load);
            }
        }
        for load in ready {
            self.answer_ready(load);
        }
        let moved: Vec<LoadId> = self.clients.iter().filter(|(_, c)| old.is_some() && c.controller == old).map(|(l, _)| *l).collect();
        moved.into_iter().for_each(|l| self.control(l, Some(new), true));
        let done: Done = Box::new(move |_| {
            let mut s = state();
            let mut later = Vec::new();
            if s.workers.get(&new).is_some_and(|w| w.phase == Phase::Activating) {
                s.set_phase(new, Phase::Activated);
                if let Some(o) = s.workers.get(&new).map(|w| w.origin.clone()) {
                    s.save(&o);
                }
                let held = s.workers.get_mut(&new).map(|w| std::mem::take(&mut w.held)).unwrap_or_default();
                for (make, a, d) in held {
                    later.extend(s.send_event(new, make, a, d));
                }
            }
            later.extend(s.look(id));
            drop(s);
            finish(later);
        });
        later.extend(self.send_event(new, Box::new(|e| vec![word("activate"), num(e)]), None, Some(done)));
        later
    }
    fn answer_ready(&mut self, load: LoadId) {
        let Some(c) = self.clients.get_mut(&load) else { return };
        let wanted = std::mem::take(&mut c.ready);
        let Some(c) = self.clients.get(&load) else { return };
        let Some(r) = self.matching(&c.origin, &c.place) else { return };
        for n in wanted {
            let mut l = vec![word("done"), Item::Num(n), word("registration")];
            l.extend(self.items(r));
            c.address.send(Kind::Service, Payload::News(l));
        }
    }
    /// Gives a client another worker, and tells it so.
    fn control(&mut self, load: LoadId, worker: Option<u64>, tell: bool) {
        let items = self.worker_items(worker);
        let Some(c) = self.clients.get_mut(&load) else { return };
        c.controller = worker;
        let mut l = vec![word("controller"), Item::Bool(tell)];
        l.extend(items);
        c.address.send(Kind::Service, Payload::News(l));
    }
    fn client_items(&self, c: &Client) -> Vec<Item> {
        let last = self.clients.values().filter(|c| c.focused > 0).map(|c| c.focused).max();
        let mut l = vec![word(&c.id), word(&c.url), word(c.kind), word(c.frame), Item::Bool(last == Some(c.focused)), num(c.ancestors.len() as u64)];
        l.extend(c.ancestors.iter().map(word));
        l
    }
}

fn undone(answer: Option<Answering>, done: Option<Done>) -> Box<dyn FnOnce() + Send> {
    Box::new(move || {
        if let Some(a) = answer {
            a(Answer::Pass);
        }
        if let Some(d) = done {
            d(false);
        }
    })
}

// ---- registering ---------------------------------------------------------

/// Puts something in the queue of a scope.
fn enqueue(origin: &str, scope: &str, work: Work) {
    let key = (origin.to_string(), scope.to_string());
    let mut s = state();
    if let Some(q) = s.queues.get_mut(&key) {
        q.push_back(work);
        return;
    }
    s.queues.insert(key.clone(), VecDeque::from([work]));
    drop(s);
    let run = move || loop {
        let next = {
            let mut s = state();
            let next = s.queues.get_mut(&key).and_then(|q| q.pop_front());
            if next.is_none() {
                s.queues.remove(&key);
            }
            next
        };
        let Some(next) = next else { return };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(next)).is_err() {
            eprintln!("rustium: registering a service worker failed");
        }
    };
    let _ = std::thread::Builder::new().name("service job".into()).spawn(run);
}

/// Who wants to know how something went, by the number they gave it.
#[derive(Clone)]
pub(crate) struct Asked {
    pub to: Address,
    pub number: f64,
}
impl Asked {
    fn done(&self, what: Vec<Item>) {
        let mut l = vec![word("done"), Item::Num(self.number)];
        l.extend(what);
        self.to.send(Kind::Service, Payload::News(l));
    }
    fn fail(&self, name: &str, why: &str) {
        self.done(vec![word("error"), word(name), word(why)]);
    }
    fn registration(&self, s: &State, id: u64) {
        let Some(r) = s.registrations.iter().find(|r| r.id == id) else { return };
        let mut l = vec![word("registration")];
        l.extend(s.items(r));
        self.done(l);
    }
}

/// What the script of a worker is loaded with.
#[derive(Clone)]
pub(crate) struct Source {
    pub origin: String,
    pub url: Url,
    pub module: bool,
    pub fetcher: Fetcher,
    pub referrer: Url,
    pub owner: Address,
}

pub(crate) fn register(from: Source, scope: String, via_cache: String, asked: Asked) {
    ANY.store(true, Ordering::Relaxed);
    let origin = from.origin.clone();
    let key = scope.clone();
    let work = move || {
        let mut s = state();
        let known = s.registrations.iter().find(|r| !r.gone && r.origin == from.origin && r.scope == scope).map(|r| r.id);
        let id = match known {
            Some(id) => {
                let newest = s.registration(id).and_then(|r| r.newest());
                let same = newest.and_then(|n| s.workers.get(&n)).is_some_and(|w| w.url == from.url && w.module == from.module);
                let r = s.registration(id).expect("it was just found");
                if same && r.via_cache == via_cache {
                    asked.registration(&s, id);
                    return;
                }
                id
            }
            None => {
                let id = s.fresh();
                s.registrations.push(Registration { id, origin: from.origin.clone(), scope, via_cache: via_cache.clone(), installing: None, waiting: None, active: None, gone: false, preload: false, preload_header: "true".into(), checking: false, notes: HashMap::default(), cookies: None });
                id
            }
        };
        drop(s);
        update(id, from, Some(via_cache), Some(asked));
    };
    enqueue(&origin, &key, Box::new(work));
}

fn script_request(from: &Source, cache: CacheMode, main: bool) -> Request {
    let dest = if main { "serviceworker" } else { "script" };
    let mut headers = vec![("Accept", "*/*"), ("Sec-Fetch-Dest", dest), ("Sec-Fetch-Mode", if main { "same-origin" } else if from.module { "cors" } else { "no-cors" })];
    if main {
        headers.push(("Service-Worker", "script"));
    }
    Request {
        headers: headers.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        referrer: Some(from.referrer.clone()),
        cache,
        keep_redirects: main,
        ..Request::default()
    }
}

/// Loads the script of a worker and says what is wrong with it.
fn load(from: &Source, scope: &str, cache: CacheMode) -> Result<Response, (&'static str, String)> {
    let r = from.fetcher.client.fetch(&from.url, &script_request(from, cache, true)).map_err(|_| ("TypeError", "An unknown error occurred when fetching the script.".to_string()))?;
    if (300..400).contains(&r.status) {
        return Err(("SecurityError", "The script resource is behind a redirect, which is disallowed.".into()));
    }
    if !(200..300).contains(&r.status) {
        return Err(("TypeError", format!("A bad HTTP response code ({}) was received when fetching the script.", r.status)));
    }
    let mime = mime_essence(&r.content_type());
    if !script::is_javascript(&mime) {
        return Err(("SecurityError", if mime.is_empty() { "The script does not have a MIME type.".into() } else { format!("The script has an unsupported MIME type ('{mime}').") }));
    }
    // It may be for the directory that it is in, unless its server says more.
    let allowed = match r.headers.get("service-worker-allowed") {
        Some(p) => from.url.join(p).ok().filter(|u| u.origin() == from.url.origin()).map(|u| u.pathname().to_string()),
        None => Some(from.url.pathname()[..from.url.pathname().rfind('/').map_or(0, |i| i + 1)].to_string()),
    };
    let path = Url::parse(scope).map(|u| u.pathname().to_string()).unwrap_or_default();
    match allowed {
        Some(p) if path.starts_with(&p) => Ok(r),
        p => Err(("SecurityError", format!("The path of the provided scope ('{path}') is not under the max scope allowed ('{}'). Adjust the scope, move the Service Worker script, or use the Service-Worker-Allowed HTTP header to allow the scope.", p.unwrap_or_default()))),
    }
}

/// Loads the script of a registration, and installs it if it is new.
fn update(id: u64, from: Source, via_cache: Option<String>, asked: Option<Asked>) {
    let (scope, newest, old_way) = {
        let mut s = state();
        let Some(r) = s.registration(id).filter(|r| !r.gone) else {
            if let Some(a) = asked {
                a.fail("TypeError", "The registration is gone.");
            }
            return;
        };
        r.checking = false;
        (r.scope.clone(), r.newest(), r.via_cache.clone())
    };
    let way = via_cache.clone().unwrap_or(old_way);
    let what = if via_cache.is_some() { "register" } else { "update" };
    let fail = |name: &str, why: &str| {
        let mut later = Vec::new();
        {
            let mut s = state();
            if s.registration(id).is_some_and(|r| r.newest().is_none()) {
                later = s.clear(id);
            }
        }
        finish(later);
        if let Some(a) = &asked {
            a.fail(name, &format!("Failed to {what} a ServiceWorker for scope ('{scope}') with script ('{}'): {why}", from.url));
        }
    };
    let fresh = |all: bool| if way == "all" || !all && way == "imports" { CacheMode::Default } else { CacheMode::NoCache };
    let r = match load(&from, &scope, fresh(true)) {
        Ok(r) => r,
        Err((name, why)) => return fail(name, &why),
    };
    // Is it another one, or are the scripts that it imports?
    let known = newest.and_then(|n| state().workers.get(&n).filter(|w| w.url == from.url && w.module == from.module).map(|w| w.scripts.clone()));
    if let Some(known) = known {
        let main = from.url.without_fragment().to_string();
        let list: Vec<(String, Response)> = known.list().iter().map(|(u, r)| (u.clone(), r.clone())).collect();
        let same = |u: &str, old: &Response| {
            if u == main {
                return old.body == r.body;
            }
            let Ok(url) = Url::parse(u) else { return true };
            match from.fetcher.client.fetch(&url, &script_request(&from, fresh(false), false)) {
                Ok(new) if new.status < 300 => new.body == old.body,
                _ => true,
            }
        };
        if list.iter().all(|(u, old)| same(u, old)) {
            let mut s = state();
            if let (Some(r), Some(v)) = (s.registration(id), via_cache) {
                r.via_cache = v;
                s.tell_registration(id);
                s.save(&from.origin);
            }
            if let Some(a) = asked {
                a.registration(&s, id);
            }
            return;
        }
    }
    let scripts = Arc::new(Scripts::default());
    scripts.put(&from.url, &r);
    let (tell, told) = channel();
    let new = {
        let mut s = state();
        let new = s.fresh();
        let w = Worker {
            registration: id,
            origin: from.origin.clone(),
            url: from.url.clone(),
            module: from.module,
            phase: Phase::Parsed,
            scripts: scripts.clone(),
            fetcher: from.fetcher.clone(),
            referrer: from.referrer.clone(),
            owner: from.owner.clone(),
            fetches: false,
            skips: false,
            run: None,
            held: Vec::new(),
        };
        s.workers.insert(new, w);
        s.start(new, Some(tell));
        new
    };
    if let Err(why) = told.recv().unwrap_or_else(|_| Err("ServiceWorker script evaluation failed".into())) {
        let mut s = state();
        s.stop(new);
        s.workers.remove(&new);
        drop(s);
        return fail("TypeError", &why);
    }
    install(id, new, via_cache, asked);
}

fn install(id: u64, new: u64, via_cache: Option<String>, asked: Option<Asked>) {
    let (tx, rx) = channel();
    let later = {
        let mut s = state();
        let Some(r) = s.registration(id) else {
            let later = s.retire(new);
            drop(s);
            return finish(later);
        };
        r.installing = Some(new);
        if let Some(v) = via_cache {
            r.via_cache = v;
        }
        s.set_phase(new, Phase::Installing);
        s.tell_registration(id);
        if let Some(a) = asked {
            a.registration(&s, id);
        }
        let origin = s.workers.get(&new).map(|w| w.origin.clone()).unwrap_or_default();
        s.broadcast(&origin, vec![word("found"), num(id)]);
        s.send_event(new, Box::new(|e| vec![word("install"), num(e)]), None, Some(Box::new(move |ok| { let _ = tx.send(ok); })))
    };
    finish(later);
    let ok = rx.recv().unwrap_or(false);
    let mut s = state();
    let mut later = Vec::new();
    let still = s.registration(id).is_some_and(|r| r.installing == Some(new));
    if !ok || !still {
        if let Some(r) = s.registration(id).filter(|_| still) {
            r.installing = None;
            s.tell_registration(id);
        }
        later.extend(s.retire(new));
        s.stop(new);
        if s.registration(id).is_some_and(|r| r.newest().is_none()) {
            later.extend(s.clear(id));
        }
    } else {
        if let Some(w) = s.workers.get(&new) {
            w.scripts.frozen.store(true, Ordering::Relaxed);
        }
        let old = s.registration(id).and_then(|r| {
            r.installing = None;
            r.waiting.replace(new)
        });
        if let Some(o) = old {
            later.extend(s.retire(o));
        }
        s.tell_registration(id);
        s.set_phase(new, Phase::Installed);
        later.extend(s.look(id));
    }
    drop(s);
    finish(later);
}

/// `registration.update()`, or what the browser does by itself.
pub(crate) fn refresh(id: u64, asked: Option<Asked>) {
    let (origin, scope, from) = {
        let mut s = state();
        let newest = s.registration(id).filter(|r| !r.gone).and_then(|r| r.newest());
        let Some(w) = newest.and_then(|n| s.workers.get(&n)) else {
            if let Some(a) = asked {
                a.fail("InvalidStateError", "Failed to update a ServiceWorker: The newest worker is null.");
            }
            return;
        };
        let from = Source { origin: w.origin.clone(), url: w.url.clone(), module: w.module, fetcher: w.fetcher.clone(), referrer: w.referrer.clone(), owner: w.owner.clone() };
        let Some(r) = s.registration(id) else { return };
        if asked.is_none() && std::mem::replace(&mut r.checking, true) {
            return;
        }
        (r.origin.clone(), r.scope.clone(), from)
    };
    enqueue(&origin, &scope, Box::new(move || {
        // It may have another one by now.
        let newest = {
            let mut s = state();
            let n = s.registration(id).and_then(|r| r.newest());
            n.and_then(|n| s.workers.get(&n)).map(|w| (w.url.clone(), w.module))
        };
        match newest {
            Some((url, _)) if url != from.url => {
                if let Some(a) = asked {
                    a.fail("TypeError", "Failed to update a ServiceWorker: Another script has been registered.");
                }
            }
            _ => update(id, from, None, asked),
        }
    }));
}

pub(crate) fn unregister(id: u64, asked: Asked) {
    let place = state().registration(id).map(|r| (r.origin.clone(), r.scope.clone()));
    let Some((origin, scope)) = place else { return asked.done(vec![word("value"), Item::Bool(false)]) };
    enqueue(&origin, &scope, Box::new(move || {
        let mut s = state();
        let known = s.registration(id).is_some_and(|r| {
            r.cookies = None;
            !std::mem::replace(&mut r.gone, true)
        });
        asked.done(vec![word("value"), Item::Bool(known)]);
        if let Some(o) = s.registration(id).map(|r| r.origin.clone()) {
            s.save(&o);
        }
        let later = s.look(id);
        drop(s);
        finish(later);
    }));
}

/// Removes all registrations of an origin at once, also those in use.
pub(crate) fn clear(origin: &str) {
    let mut s = state();
    let ids: Vec<u64> = s.registrations.iter().filter(|r| r.origin == origin).map(|r| r.id).collect();
    let mut later = Later::new();
    for id in ids {
        let Some(r) = s.registration(id) else { continue };
        r.gone = true;
        r.cookies = None;
        let active = r.active;
        let held: Vec<LoadId> = s.clients.iter().filter(|(_, c)| active.is_some() && c.controller == active).map(|(l, _)| *l).collect();
        held.into_iter().for_each(|l| s.control(l, None, true));
        later.extend(s.clear(id));
    }
    drop(s);
    finish(later);
}

/// Gives the registration for an address, or all of an origin.
pub(crate) fn find(origin: &str, url: Option<&str>, asked: &Asked) {
    let s = state();
    match url {
        Some(u) => match s.matching(origin, u).filter(|r| r.newest().is_some()) {
            Some(r) => asked.registration(&s, r.id),
            None => asked.done(vec![word("value"), Item::Undefined]),
        },
        None => {
            let all: Vec<&Registration> = s.registrations.iter().filter(|r| !r.gone && r.origin == origin && r.newest().is_some()).collect();
            let mut l = vec![word("registrations"), num(all.len() as u64)];
            all.iter().for_each(|r| l.extend(s.items(r)));
            asked.done(l);
        }
    }
}
/// Answers once the page has an active registration.
pub(crate) fn ready(load: LoadId, number: f64) {
    let mut s = state();
    let Some(c) = s.clients.get_mut(&load) else { return };
    c.ready.push(number);
    let c = &s.clients[&load];
    if s.matching(&c.origin, &c.place).is_some_and(|r| r.active.is_some()) {
        s.answer_ready(load);
    }
}
pub(crate) fn preload(id: u64, change: Option<(Option<bool>, Option<String>)>, asked: &Asked) {
    let mut s = state();
    let Some(r) = s.registration(id) else { return asked.fail("InvalidStateError", "The registration does not have an active worker.") };
    if let Some((on, header)) = change {
        if r.active.is_none() {
            return asked.fail("InvalidStateError", "The registration does not have an active worker.");
        }
        r.preload = on.unwrap_or(r.preload);
        r.preload_header = header.unwrap_or(std::mem::take(&mut r.preload_header));
        let origin = r.origin.clone();
        s.save(&origin);
        return asked.done(vec![word("value"), Item::Undefined]);
    }
    asked.done(vec![word("preload"), Item::Bool(r.preload), word(&r.preload_header)]);
}

// ---- clients -------------------------------------------------------------

/// The place of a page or worker among those that can have a service worker.
pub(crate) struct Seat(LoadId);
impl Drop for Seat {
    fn drop(&mut self) {
        let mut s = state();
        let Some(c) = s.clients.remove(&self.0) else { return };
        let id = c.controller.and_then(|w| s.workers.get(&w)).map(|w| w.registration);
        let later = id.map(|id| s.look(id)).unwrap_or_default();
        drop(s);
        finish(later);
    }
}

/// Takes in a page or worker. Those without an address of their own have the
/// worker of the one that made them.
pub(crate) fn arrive(c: &Core, kind: &'static str, frame: &'static str, from: Option<LoadId>, was: Option<LoadId>) -> Option<Seat> {
    let (mut reserved, mut waits) = (None, None);
    let origin = c.storage_place();
    if ANY.load(Ordering::Relaxed) {
        let mut s = state();
        s.apart.remove(&c.load);
        s.ways.remove(&c.load);
        reserved = s.reserved.remove(&c.load);
        // A worker may have sent the last one here. It only gets to know its
        // own clients.
        waits = was.and_then(|w| s.sent.remove(&w));
        if waits.is_some() && was.and_then(|w| s.clients.get(&w)).is_none_or(|x| x.origin != origin) {
            drop(s);
            waits.take().into_iter().for_each(|a| a.done(vec![word("value"), Item::Null]));
        }
    }
    if c.origin.starts_with("null") || !Url::parse(&c.origin).is_ok_and(|u| is_fit(&u)) {
        return None;
    }
    let mut s = state();
    let url = c.url.to_string();
    let own = matches!(c.url.scheme.as_str(), "http" | "https");
    let controller = if own {
        // It may have been sent elsewhere.
        let r = s.matching(&origin, &url).and_then(|r| r.active);
        match &reserved {
            Some((Some(w), ..)) if s.matching(&origin, &url).map(|r| r.id) == s.workers.get(w).map(|w| w.registration) => Some(*w),
            _ => r,
        }
    } else {
        from.and_then(|l| s.clients.get(&l)).and_then(|c| c.controller)
    };
    let place = if own { url.clone() } else { from.and_then(|l| s.clients.get(&l)).map(|c| c.place.clone()).unwrap_or_default() };
    let order = s.fresh();
    let client = Client {
        place,
        id: reserved.map_or_else(new_id, |r| r.1),
        address: Address { deliver: c.env.fetcher.deliver(), load: c.load },
        origin,
        url,
        kind,
        frame,
        ancestors: c.ancestors.clone(),
        controller,
        ready: Vec::new(),
        order,
        focused: if frame == "top-level" { order } else { 0 },
    };
    if let Some(a) = waits {
        a.done(vec![word("value"), word(&client.id)]);
    }
    s.clients.insert(c.load, client);
    Some(Seat(c.load))
}
/// A page has got the focus.
pub(crate) fn focused(load: LoadId) {
    let mut s = state();
    let now = s.fresh();
    if let Some(c) = s.clients.get_mut(&load) {
        c.focused = now;
    }
}
/// A document that is on its way has nothing to do with workers.
pub(crate) fn keep_apart(load: LoadId) {
    if ANY.load(Ordering::Relaxed) {
        state().apart.insert(load);
    }
}
/// A document is loaded again, or the history leads back to it.
pub(crate) fn note_way(load: LoadId, again: bool) {
    if ANY.load(Ordering::Relaxed) {
        state().ways.insert(load, (again, !again));
    }
}
/// A worker sends a client to another address.
pub(crate) fn navigate(id: &str, url: &str, asked: Asked) {
    let mut s = state();
    let Some((load, to)) = s.clients.iter().find(|(_, c)| c.id == id).map(|(l, c)| (*l, c.address.clone())) else { return asked.done(vec![word("value"), Item::Null]) };
    s.sent.insert(load, asked);
    to.send(Kind::Service, Payload::News(vec![word("go"), word(url)]));
}
/// What the referrer of a request is by its policy. Null stands for the page.
pub(crate) fn fill_referrer(l: &mut [Item], page: &Url, usual: rustium_net::ReferrerPolicy) {
    if l.len() < 8 {
        return;
    }
    let policy = rustium_net::ReferrerPolicy::parse(&text_of(&l[7])).unwrap_or(usual);
    let from = match &l[6] {
        Item::Null | Item::Undefined => Some(page.clone()),
        i => Url::parse(&text_of(i)).ok(),
    };
    let to = Url::parse(&text_of(&l[0])).ok();
    l[6] = word(from.zip(to).and_then(|(f, t)| rustium_net::referrer(&f, &t, policy)).unwrap_or_default());
    l[7] = word(policy_name(policy));
}
fn policy_name(p: rustium_net::ReferrerPolicy) -> &'static str {
    use rustium_net::ReferrerPolicy::*;
    match p {
        NoReferrer => "no-referrer",
        NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
        Origin => "origin",
        OriginWhenCrossOrigin => "origin-when-cross-origin",
        SameOrigin => "same-origin",
        StrictOrigin => "strict-origin",
        StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
        UnsafeUrl => "unsafe-url",
    }
}
pub(crate) fn controller(load: LoadId) -> Vec<Item> {
    let s = state();
    s.worker_items(s.clients.get(&load).and_then(|c| c.controller))
}

/// The clients that a worker sees: all of its origin, or those that it
/// controls.
pub(crate) fn clients(worker: u64, all: bool, kind: &str) -> Vec<Vec<Item>> {
    let s = state();
    let Some(w) = s.workers.get(&worker) else { return Vec::new() };
    let mut l: Vec<&Client> = s.clients.values().filter(|c| c.origin == w.origin && (all || c.controller == Some(worker)) && (kind == "all" || c.kind == kind)).collect();
    l.sort_by_key(|c| (c.kind != "window", std::cmp::Reverse(c.focused), c.order));
    l.into_iter().map(|c| s.client_items(c)).collect()
}
pub(crate) fn client(worker: u64, id: &str) -> Option<Vec<Item>> {
    let s = state();
    let w = s.workers.get(&worker)?;
    s.clients.values().find(|c| c.id == id && c.origin == w.origin).map(|c| s.client_items(c))
}
/// Sends something to a client.
pub(crate) fn tell(id: &str, items: Vec<Item>) -> bool {
    let s = state();
    let Some(c) = s.clients.values().find(|c| c.id == id) else { return false };
    c.address.send(Kind::Service, Payload::News(items));
    true
}
/// A worker sends a message to a client.
pub(crate) fn say(worker: u64, id: &str, message: Vec<Item>) {
    let mut l = vec![word("message")];
    l.extend(state().worker_items(Some(worker)));
    l.extend(message);
    tell(id, l);
}
/// Somebody sends a message to a worker.
pub(crate) fn post(worker: u64, from: Result<LoadId, u64>, message: Vec<Item>) {
    let mut s = state();
    let source = match from {
        Ok(load) => match s.clients.get(&load) {
            Some(c) => s.client_items(c),
            None => vec![Item::Null],
        },
        Err(w) => s.worker_items(Some(w)),
    };
    let is_worker = from.is_err();
    let later = s.send_event(worker, Box::new(move |e| {
        let mut l = vec![word("message"), num(e), Item::Bool(is_worker)];
        l.extend(source);
        l.extend(message);
        l
    }), None, None);
    drop(s);
    finish(later);
}

/// What a registration keeps under a name, which `text` replaces.
pub(crate) fn note(id: u64, name: &str, text: Option<String>) -> Option<String> {
    let mut s = state();
    let r = s.registration(id).filter(|r| !r.gone)?;
    let Some(t) = text else { return r.notes.get(name).cloned() };
    let (old, origin) = (r.notes.insert(name.into(), t), r.origin.clone());
    s.save(&origin);
    old
}
/// Sends an event of some kind to the active worker of a registration.
pub(crate) fn notify(id: u64, about: Vec<Item>) {
    let mut s = state();
    let Some(worker) = s.registration(id).and_then(|r| r.active) else { return };
    let later = s.send_event(worker, Box::new(move |e| {
        let mut l = vec![word("event"), num(e)];
        l.extend(about);
        l
    }), None, None);
    drop(s);
    finish(later);
}
/// Has the worker of a registration hear of cookies: those of some addresses,
/// with a name if there is one. Takes the place of what it asked for before.
pub(crate) fn hear_cookies(id: u64, client: &rustium_net::Client, list: Vec<(Option<String>, Url)>) {
    type Change = (u64, String, Option<String>);
    // The jar is locked while it tells of changes, so somebody else has to
    // pass them on.
    static NEWS: LazyLock<Mutex<Sender<Change>>> = LazyLock::new(|| {
        let (tx, rx) = channel::<Change>();
        std::thread::spawn(move || {
            for (id, name, value) in rx {
                notify(id, vec![word("cookiechange"), word(name), value.map_or(Item::Null, word)]);
            }
        });
        Mutex::new(tx)
    });
    let alive = Arc::new(());
    let (weak, mut around) = (Arc::downgrade(&alive), Vec::new());
    if let Some(r) = state().registration(id) {
        r.cookies = Some(alive);
        if let Some((_, top)) = r.origin.split_once('^') {
            around = vec!["null".into(), top.to_string()];
        }
    }
    // One change that several of them are about is one event.
    let last = Arc::new(Mutex::new(None));
    for (wanted, url) in list {
        let (weak, last) = (weak.clone(), last.clone());
        let news = NEWS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        client.watch_cookies(url, &around, Box::new(move |name, value| {
            if weak.strong_count() == 0 {
                return false;
            }
            if wanted.as_deref().is_none_or(|w| w == name) {
                let now = Some((name.to_string(), value.map(str::to_string)));
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                if *last != now {
                    last.clone_from(&now);
                    let _ = news.send((id, name.to_string(), value.map(str::to_string)));
                }
            }
            true
        }));
    }
}

pub(crate) fn skip_waiting(worker: u64) {
    let mut s = state();
    let Some(w) = s.workers.get_mut(&worker) else { return };
    w.skips = true;
    let id = w.registration;
    let later = s.look(id);
    drop(s);
    finish(later);
}
/// Takes over all clients in scope. Fails unless the worker is active.
pub(crate) fn claim(worker: u64) -> bool {
    let mut s = state();
    let Some(id) = s.workers.get(&worker).map(|w| w.registration) else { return false };
    let Some(r) = s.registration(id).filter(|r| r.active == Some(worker)) else { return false };
    let origin = r.origin.clone();
    let mine: Vec<LoadId> = s.clients.iter().filter(|(_, c)| c.origin == origin && c.controller != Some(worker) && s.matching(&c.origin, &c.place).is_some_and(|r| r.id == id)).map(|(l, _)| *l).collect();
    let mut left = Vec::new();
    for l in mine {
        left.extend(s.clients.get(&l).and_then(|c| c.controller).and_then(|w| s.workers.get(&w)).map(|w| w.registration));
        s.control(l, Some(worker), true);
    }
    let later: Later = left.into_iter().flat_map(|id| s.look(id)).collect();
    drop(s);
    finish(later);
    true
}
/// What a worker knows of itself: its registration, then its own number.
pub(crate) fn own(worker: u64) -> Vec<Item> {
    let s = state();
    let r = s.workers.get(&worker).and_then(|w| s.registrations.iter().find(|r| r.id == w.registration));
    let mut l = r.map_or(vec![Item::Null], |r| s.items(r));
    l.extend(s.worker_items(Some(worker)));
    l
}

// ---- requests ------------------------------------------------------------

/// Whether the worker of a client wants to see its requests.
pub(crate) fn watches(load: LoadId) -> Option<u64> {
    if !ANY.load(Ordering::Relaxed) {
        return None;
    }
    let s = state();
    let c = s.clients.get(&load)?.controller?;
    s.workers.get(&c).filter(|w| w.fetches).map(|_| c)
}
/// Sends a request to a worker: the body and what `packRequest` makes.
pub(crate) fn ask(worker: u64, load: LoadId, body: Item, request: Vec<Item>, answer: Answering) {
    let mut s = state();
    let client = s.clients.get(&load).map(|c| c.id.clone()).unwrap_or_default();
    let make = Box::new(move |e| {
        let mut l = vec![word("fetch"), num(e), word(client), word(""), Item::Bool(false), Item::Null, body];
        l.extend(request);
        l
    });
    let later = s.send_event(worker, make, Some(answer), None);
    drop(s);
    finish(later);
}

/// The request of a job in the form of the boot code.
fn pack(job: &Job, navigation: bool, (again, back): (bool, bool)) -> Vec<Item> {
    let r = &job.request;
    let find = |n: &str| r.headers.iter().find(|h| h.0.eq_ignore_ascii_case(n)).map(|h| h.1.as_str());
    let mode = if navigation { "navigate" } else { find("sec-fetch-mode").unwrap_or("no-cors") };
    let dest = if navigation { find("sec-fetch-dest").unwrap_or("document") } else { find("sec-fetch-dest").unwrap_or("") };
    let near = r.initiator.as_ref().or(r.referrer.as_ref()).is_some_and(|f| f.origin() == job.url.origin());
    let credentials = if !r.credentials.is_empty() { r.credentials } else { match (navigation || mode == "no-cors", r.anonymous) {
        (true, _) => "include",
        (_, false) if near => "same-origin",
        (_, false) => "include",
        (_, true) if near => "omit",
        (_, true) => "same-origin",
    } };
    let cache = match r.cache {
        CacheMode::NoStore => "no-store",
        CacheMode::Reload => "reload",
        CacheMode::NoCache => "no-cache",
        CacheMode::ForceCache => "force-cache",
        CacheMode::OnlyIfCached => "only-if-cached",
        _ => "default",
    };
    let referrer = r.referrer.as_ref().and_then(|f| rustium_net::referrer(f, &job.url, r.policy)).unwrap_or_default();
    let policy = policy_name(r.policy);
    let method = if r.method.is_empty() { "GET" } else { &r.method };
    let headers: Vec<_> = r.headers.iter().filter(|h| !h.0.to_ascii_lowercase().starts_with("sec-") && !h.0.eq_ignore_ascii_case("origin")).collect();
    let dest = if dest == "empty" { "" } else { dest };
    let mut l: Vec<Item> = [job.url.to_string().as_str(), method, mode, credentials, cache, if navigation { "manual" } else { "follow" }, &referrer, policy, &r.integrity].iter().map(word).collect();
    l.extend([Item::Bool(false), word(dest), num(headers.len() as u64)]);
    headers.into_iter().for_each(|h| l.extend([word(&h.0), word(&h.1)]));
    l.extend([Item::Bool(again), Item::Bool(back)]);
    l
}

/// A response of a worker as the network would give it.
fn unpack(items: &[Item], asked: &Url) -> Option<Response> {
    let mut at = items.iter();
    let kind = text_of(at.next()?);
    let mut read = |first: bool| {
        let status = number_of(at.next()) as u16;
        let reason = text_of(at.next()?);
        let url = text_of(at.next()?);
        if first {
            at.next();
        }
        let body = match at.next()? {
            Item::Bytes(b) => b.clone(),
            _ => Vec::new(),
        };
        let mut headers = Vec::new();
        for _ in 0..number_of(at.next()) as usize {
            headers.push((text_of(at.next()?), text_of(at.next()?)));
        }
        if !reason.is_empty() {
            headers.push((":reason".into(), reason));
        }
        let url = Url::parse(&url).unwrap_or_else(|_| asked.clone());
        Some(Response { url, status, headers: Headers(headers), body, referrer: None, timing: None })
    };
    let own = read(true)?;
    // What the page may not see is still what images and documents need.
    if kind.starts_with("opaque") { read(false) } else { Some(own) }
}

/// Lets a worker answer a request, if there is one for it. Otherwise gives it
/// back.
pub(crate) fn intercept(f: &Fetcher, job: Job, hops: u32) -> Option<Job> {
    if !ANY.load(Ordering::Relaxed) {
        return Some(job);
    }
    let navigation = job.kind == Kind::Document;
    if !navigation && !matches!(job.kind, Kind::Script(_) | Kind::Sheet(_) | Kind::Image(_) | Kind::Font(_) | Kind::External(_) | Kind::Preload(_)) {
        return Some(job);
    }
    if !matches!(job.url.scheme.as_str(), "http" | "https") {
        return Some(job);
    }
    let answer = |f: &Fetcher, job: Job| -> Answering {
        let f = f.clone();
        Box::new(move |a| f.go_on(job, a, hops))
    };
    if job.initiator.is_some_and(|i| matches!(i.0, "object" | "embed")) {
        return Some(job);
    }
    if navigation {
        let load = job.load;
        let dest = job.request.headers.iter().find(|h| h.0.eq_ignore_ascii_case("sec-fetch-dest")).map(|h| h.1.clone()).unwrap_or_default();
        return arrange(&job.url.clone(), &job.request.place.around.clone(), load, &dest, Item::Bytes(job.request.body.clone()), job, |j, w| pack(j, true, w), |j| answer(f, j));
    }
    let Some(worker) = watches(job.load) else { return Some(job) };
    let (items, load) = (pack(&job, false, (false, false)), job.load);
    ask(worker, load, Item::Null, items, answer(f, job));
    None
}
/// Finds the worker for a new document or worker, and lets it answer.
fn arrange<T>(url: &Url, around: &[String], load: LoadId, dest: &str, body: Item, job: T, pack: impl FnOnce(&T, (bool, bool)) -> Vec<Item>, answer: impl FnOnce(T) -> Answering) -> Option<T> {
    let mut s = state();
    // Another site gets another client.
    let old = s.reserved.remove(&load).filter(|o| o.2 == url.origin());
    let way = s.ways.get(&load).copied().unwrap_or_default();
    if s.apart.contains(&load) || !is_fit(url) || matches!(dest, "object" | "embed") {
        return Some(job);
    }
    let Some((worker, id, preload, header)) = s.matching(&crate::core::partitioned(&url.origin(), around), &url.to_string()).and_then(|r| Some((r.active?, r.id, r.preload, r.preload_header.clone()))) else {
        if let Some(o) = old {
            s.reserved.insert(load, (None, o.1, o.2));
        }
        return Some(job);
    };
    let client = old.map_or_else(new_id, |o| o.1);
    s.reserved.insert(load, (Some(worker), client.clone(), url.origin()));
    // Its script may have changed since.
    let _ = std::thread::Builder::new().name("service check".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        refresh(id, None);
    });
    if !s.workers.get(&worker).is_some_and(|w| w.fetches) {
        return Some(job);
    }
    let request = pack(&job, way);
    let answer = answer(job);
    let make = Box::new(move |e| {
        let mut l = vec![word("fetch"), num(e), word(""), word(client), Item::Bool(preload), word(header), body];
        l.extend(request);
        l
    });
    let later = s.send_event(worker, make, Some(answer), None);
    drop(s);
    finish(later);
    None
}
impl Fetcher {
    /// Does what a worker says to a request.
    fn go_on(&self, job: Job, a: Answer, hops: u32) {
        let ready = match a {
            Answer::Pass if job.kind == Kind::Document => return self.step(job, hops),
            Answer::Pass => None,
            Answer::Fail => Some(Err("a service worker refused it".into())),
            Answer::Give(items) => match unpack(&items, &job.url) {
                Some(mut r) if job.kind == Kind::Document && rustium_net::is_redirect(&r) => {
                    // It leads on from where the worker has got it.
                    if let Some(next) = r.headers.get("location").and_then(|l| r.url.join(l).ok()) {
                        r.headers.0.retain(|h| !h.0.eq_ignore_ascii_case("location"));
                        r.headers.0.push(("Location".into(), next.to_string()));
                    }
                    return self.follow(job, &r, hops);
                }
                Some(mut r) => {
                    let opaque = items.first().is_some_and(|k| text_of(k) == "opaque") && job.kind != Kind::Document;
                    if let Err(e) = if opaque { rustium_net::demand(&r.url.clone(), &job.request, &mut r) } else { Ok(()) } {
                        return self.queue(job, Some(Err(e.to_string())));
                    }
                    r.referrer = job.request.referrer.as_ref().and_then(|from| rustium_net::referrer(from, &job.url, job.request.policy));
                    Some(Ok(r))
                }
                None => Some(Err("a service worker gave no response".into())),
            },
        };
        self.queue(job, ready);
    }
    /// Goes where a redirect leads.
    pub(crate) fn follow(&self, mut job: Job, r: &Response, hops: u32) {
        if hops >= 20 {
            return self.queue(job, Some(Err("too many redirects".into())));
        }
        match rustium_net::redirect(&job.url, &mut job.request, r) {
            Ok(next) => job.url = next,
            Err(e) => return self.queue(job, Some(Err(e.to_string()))),
        }
        if let Some(job) = intercept(self, job, hops + 1) {
            self.step(job, hops + 1);
        }
    }
}
/// Whether there has been any service worker.
pub(crate) fn exist() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// Loads the script of a dedicated or shared worker, or something that a
/// script waits for, by way of a service worker if there is one for it.
pub(crate) fn fetch(f: &Fetcher, load: LoadId, main: bool, url: &Url, request: &Request) -> Result<Response, String> {
    let direct = |f: &Fetcher| f.client.fetch(url, request).map_err(|e| e.to_string());
    if !ANY.load(Ordering::Relaxed) || !matches!(url.scheme.as_str(), "http" | "https") {
        return direct(f);
    }
    let job = Job { load, kind: Kind::Wake, url: url.clone(), request: request.clone(), initiator: None };
    let (tx, rx) = channel();
    let answer: Answering = Box::new(move |a| drop(tx.send(a)));
    if main {
        let answer = move |_| answer;
        if arrange(url, &request.place.around, load, "worker", Item::Null, job, |j, w| pack(j, false, w), answer).is_some() {
            return direct(f);
        }
    } else {
        let Some(w) = watches(load) else { return direct(f) };
        ask(w, load, Item::Null, pack(&job, false, (false, false)), answer);
    }
    match rx.recv() {
        Ok(Answer::Pass) => direct(f),
        Ok(Answer::Give(items)) => unpack(&items, url).ok_or_else(|| "a service worker gave no response".into()),
        _ => Err("a service worker refused it".into()),
    }
}

// ---- events --------------------------------------------------------------

/// A worker answers a request.
pub(crate) fn answered(event: u64, a: Answer) {
    let answer = state().events.get_mut(&event).and_then(|e| e.answer.take());
    if let Some(f) = answer {
        f(a);
    }
}
/// A worker is done with an event.
pub(crate) fn done(event: u64, ok: bool) {
    let mut s = state();
    let Some(e) = s.events.remove(&event) else { return };
    let mut later: Later = Vec::new();
    if e.answer.is_some() {
        later.push(undone(e.answer, None));
    }
    if let Some(d) = e.done {
        later.push(Box::new(move || d(ok)));
    }
    if let Some((id, phase)) = s.workers.get(&e.worker).map(|w| (w.registration, w.phase)) {
        if phase == Phase::Redundant && !s.is_busy(e.worker) {
            s.stop(e.worker);
        }
        later.extend(s.look(id));
    }
    drop(s);
    finish(later);
}
/// The thread of a worker has ended.
fn over(id: u64, run: u64) {
    let mut s = state();
    if let Some(w) = s.workers.get_mut(&id).filter(|w| w.run.as_ref().is_some_and(|r| r.number == run)) {
        w.run = None;
    }
    let lost: Vec<u64> = s.events.iter().filter(|(_, e)| e.run == run).map(|(n, _)| *n).collect();
    let lost: Vec<Event> = lost.into_iter().filter_map(|n| s.events.remove(&n)).collect();
    drop(s);
    for e in lost {
        if let Some(a) = e.answer {
            a(Answer::Fail);
        }
        if let Some(d) = e.done {
            d(false);
        }
    }
}

// ---- the thread ----------------------------------------------------------

struct Life {
    id: u64,
    number: u64,
    url: Url,
    code: Response,
    module: bool,
    origin: String,
    fetcher: Fetcher,
    kill: Arc<AtomicBool>,
    owner: Address,
    told: Option<Sender<Result<(), String>>>,
}

fn live(l: Life, rx: &Receiver<Reply>) {
    let tell = |r: Result<(), String>| {
        if let Some(t) = &l.told {
            let _ = t.send(r);
        }
    };
    let env = Shared::new(l.fetcher.clone());
    let mut c = Core::new(LoadId(0), &l.url, &crate::core::Markup::html(""), true, Default::default(), &env);
    while c.parse().is_some_and(|s| s != rustium_html::Step::Done) {}
    c.tasks.clear();
    c.after.clear();
    // The origin may be inside of another site.
    let (origin, top) = l.origin.split_once('^').unwrap_or((&l.origin, ""));
    c.origin = origin.to_string();
    if !top.is_empty() {
        c.around = vec!["null".into(), top.to_string()];
    }
    (c.rules, c.rules.sandbox) = (Rules::of(&l.code), None);
    c.rules.isolated = c.rules.embed != rustium_net::Embed::Any;
    c.js.scripts.finish();
    c.worker = Some(Box::new(Side::service(l.id, l.kill.clone(), l.owner.clone())));
    let mut vm = Box::new(Vm::new());
    vm.set_stack_size(worker::STACK - (8 << 20));
    vm.can_block = false;
    vm.host = Some(Box::new(c));
    js::install(&mut vm);
    let vm = &mut *vm;
    let args = [Value::Num(2.0), Value::Bool(l.module), vm.new_str("")];
    if let Err(e) = js::hosted(vm, "workerScope", &args) {
        let e = vm.error_text(e);
        eprintln!("rustium: a service worker failed to start: {e}");
    }
    vm.release(0);
    js::enter(vm);
    let code = rustium_net::decode_css(&l.code.body, "text/plain; charset=utf-8", None);
    let failed = |why: &str| Err(format!("ServiceWorker script evaluation failed{}{why}", if why.is_empty() { "" } else { ": " }));
    let mut root = None;
    if l.module {
        root = Some(script::start_module(vm, &l.url, &code));
    } else {
        let this = Value::Obj(vm.global_this);
        let f = match vm.compile_script(Vm::new_source(&code, &l.url.to_string(), 1)) {
            Ok(f) => f,
            Err(e) => return tell(failed(&vm.error_text(e))),
        };
        vm.keep(Value::Obj(f));
        if let Err(e) = vm.call(Value::Obj(f), this, &[]) {
            let why = vm.error_text(e);
            js::report(vm, e);
            worker::pass_on_messages(vm);
            if l.told.is_some() {
                return tell(failed(&why));
            }
        }
        checkpoint(vm);
        vm.release(0);
    }
    let mut begun = false;
    let mut waiting = Vec::new();
    let mut used = Instant::now();
    loop {
        if let Some(m) = root {
            match script::run_module(vm, m, true) {
                script::Outcome::Waiting => {}
                script::Outcome::Done => root = None,
                script::Outcome::Failed(e) if l.told.is_some() => return tell(failed(&e)),
                script::Outcome::Failed(_) => root = None,
            }
        }
        if root.is_none() && !std::mem::replace(&mut begun, true) {
            let fetches = js(vm).listened.contains(&rustium_js::string::Str::from("fetch"));
            if let Some(w) = state().workers.get_mut(&l.id) {
                w.fetches |= fetches;
            }
            tell(Ok(()));
        }
        if begun {
            for r in waiting.drain(..) {
                crate::page::deliver(vm, r);
                vm.release(0);
            }
        }
        if !worker::is_over(vm) {
            js::tick(vm);
        }
        worker::pass_on_messages(vm);
        if worker::is_over(vm) {
            return;
        }
        let now = Instant::now();
        let end = used + IDLE;
        let until = js::next_wake(js::core_ref(vm)).map_or(end, |t| t.min(end));
        let mut next = match rx.recv_timeout(until.saturating_duration_since(now)) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if next.is_none() && Instant::now() >= end {
            // Nothing can come while this looks.
            let mut s = state();
            if s.is_busy(l.id) {
                used = Instant::now();
            } else {
                match rx.try_recv() {
                    Ok(r) => next = Some(r),
                    Err(_) => {
                        if let Some(w) = s.workers.get_mut(&l.id).filter(|w| w.run.as_ref().is_some_and(|r| r.number == l.number)) {
                            w.run = None;
                        }
                        return;
                    }
                }
            }
        }
        let since = Instant::now();
        while let Some(r) = next {
            if worker::is_over(vm) {
                break;
            }
            vm.release(0);
            js::enter(vm);
            match r.kind {
                Kind::Wake => {}
                Kind::Service if !begun => waiting.push(r),
                _ => {
                    if r.kind == Kind::Service {
                        used = Instant::now();
                    }
                    crate::page::deliver(vm, r);
                }
            }
            next = if since.elapsed().as_millis() < 10 { rx.try_recv().ok() } else { None };
        }
    }
}

/// The service worker that this code runs in.
pub(crate) fn here(vm: &mut Vm) -> Option<u64> {
    core(vm).worker.as_ref().and_then(|w| w.service)
}
