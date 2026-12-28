//! Workers: pages without a document that run in threads of their own
//! (HTML Standard §10.2).

use crate::policy::Rules;
use crate::core::{Core, Cors, Shared};
use crate::fetcher::{Fetcher, Kind, LoadId, Payload, Reply};
use crate::js::{self, checkpoint, core, js};
use crate::post::{self, Address};
use crate::script;
use rustium_css::Viewport;
use rustium_js::heap::Value;
use rustium_js::vm::Vm;
use rustium_net::{mime_essence, Embed, Request, Response};
use rustium_url::Url;
use rustium_dom::quick::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

/// What a worker tells the page that made it.
#[derive(Debug)]
pub enum WorkerEvent {
    /// Its script has run.
    Started,
    /// It does not ask for the same from what it loads.
    Unwelcome(Url),
    /// Its script could not be loaded.
    Failed(String),
    /// Nobody in the worker handled an error.
    Error { message: String, file: String, line: f64, column: f64 },
    Log(&'static str, String),
}

/// The worker's own view of itself.
pub(crate) struct Side {
    kill: Arc<AtomicBool>,
    pub shared: bool,
    pub closing: bool,
    /// Who hears about errors, with the number that they know it by.
    owner: (Address, u32),
    /// The number of a service worker.
    pub service: Option<u64>,
}

impl Side {
    pub fn service(id: u64, kill: Arc<AtomicBool>, owner: Address) -> Side {
        Side { kill, shared: false, closing: false, owner: (owner, 0), service: Some(id) }
    }
    pub fn is_killed(&self) -> bool {
        self.kill.load(Ordering::Relaxed)
    }
    pub fn tell(&self, e: WorkerEvent) {
        self.owner.0.send(Kind::Worker(self.owner.1), Payload::Worker(e));
    }
}

/// A worker as its owner has it. It ends when the owner lets go of it.
pub(crate) struct Handle {
    kill: Arc<AtomicBool>,
    wake: Sender<Reply>,
    shared: Option<Key>,
}

/// Origin, address and name of a shared worker.
type Key = (String, String, String);

struct Known {
    users: usize,
    options: (bool, Cors),
    kill: Arc<AtomicBool>,
    wake: Sender<Reply>,
}

fn known() -> MutexGuard<'static, HashMap<Key, Known>> {
    static KNOWN: LazyLock<Mutex<HashMap<Key, Known>>> = LazyLock::new(Default::default);
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

fn nudge(kind: Kind) -> Reply {
    Reply { load: LoadId(0), kind, result: Ok(Payload::Nothing) }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(key) = &self.shared {
            let mut all = known();
            if let Some(k) = all.get_mut(key).filter(|k| Arc::ptr_eq(&k.kill, &self.kill)) {
                k.users -= 1;
                if k.users > 0 {
                    return;
                }
                all.remove(key);
            }
        }
        self.kill.store(true, Ordering::Relaxed);
        let _ = self.wake.send(nudge(Kind::Wake));
    }
}

pub(crate) struct Start {
    pub url: Url,
    pub name: String,
    pub module: bool,
    pub shared: bool,
    /// Its end of the first connection.
    pub port: u64,
    pub origin: String,
    pub referrer: Url,
    /// Whose cookies the requests for modules carry.
    pub cors: Cors,
    pub owner: (Address, u32),
    pub fetcher: Fetcher,
    /// Those of the owner.
    pub rules: Rules,
    pub guard: Option<rustium_net::Guard>,
    /// That of the page.
    pub place: rustium_net::Place,
}

/// Starts a worker, or connects to the one that is there. An error says why
/// that one cannot be used.
pub(crate) fn start(s: Start) -> Result<Handle, String> {
    let key = s.shared.then(|| (crate::core::partitioned(&s.origin, &s.place.around), s.url.to_string(), s.name.clone()));
    if let Some(key) = &key {
        if let Some(k) = known().get_mut(key) {
            if k.options != (s.module, s.cors) {
                return Err("a worker with other options has the same name".into());
            }
            k.users += 1;
            let _ = k.wake.send(nudge(Kind::Connect(s.port)));
            s.owner.0.send(Kind::Worker(s.owner.1), Payload::Worker(WorkerEvent::Started));
            return Ok(Handle { kill: k.kill.clone(), wake: k.wake.clone(), shared: Some(key.clone()) });
        }
    }
    let kill = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel::<Reply>();
    let handle = Handle { kill: kill.clone(), wake: tx.clone(), shared: key.clone() };
    if let Some(key) = key {
        known().insert(key, Known { users: 1, options: (s.module, s.cors), kill: kill.clone(), wake: tx.clone() });
    }
    // Pages can throw away the address of a blob as soon as this returns.
    let ready = (s.url.scheme == "blob").then(|| s.fetcher.client.fetch(&s.url, &Request::default()).map_err(|e| e.to_string()));
    let (address, id) = (s.owner.0.clone(), s.owner.1);
    let work = move || {
        let told = (s.owner.0.clone(), s.owner.1);
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(s, kill, ready, tx, &rx)));
        if ok.is_err() {
            told.0.send(Kind::Worker(told.1), Payload::Worker(WorkerEvent::Failed("the worker crashed".into())));
        }
    };
    if std::thread::Builder::new().name("worker".into()).stack_size(STACK).spawn(work).is_err() {
        address.send(Kind::Worker(id), Payload::Worker(WorkerEvent::Failed("no more threads".into())));
    }
    Ok(handle)
}

pub(crate) const STACK: usize = 64 << 20;

fn load(s: &Start, id: LoadId, ready: Option<Result<Response, String>>) -> Result<(Url, String, Rules), String> {
    let headers = [("Accept", "*/*"), ("Sec-Fetch-Dest", if s.shared { "sharedworker" } else { "worker" }), ("Sec-Fetch-Mode", "same-origin")];
    let request = Request {
        headers: headers.map(|(k, v)| (k.to_string(), v.to_string())).to_vec(),
        referrer: Some(s.referrer.clone()),
        policy: s.rules.referrer,
        guard: s.guard.clone(),
        anonymous: s.cors == Cors::Omit,
        place: s.place.clone(),
        ..Request::default()
    };
    let r = match ready {
        Some(r) => r?,
        None => crate::service::fetch(&s.fetcher, id, true, &s.url, &request)?,
    };
    if r.status >= 300 {
        return Err(format!("HTTP status {}", r.status));
    }
    let mut url = r.url.clone();
    if matches!(url.scheme.as_str(), "http" | "https") {
        if url.origin() != s.url.origin() {
            return Err("it is on another site".into());
        }
        let mime = mime_essence(&r.content_type());
        if !script::is_javascript(&mime) {
            return Err(format!("its type is \"{mime}\""));
        }
    }
    url.fragment = s.url.fragment.clone();
    // What has no response of its own follows the rules of its owner.
    let mut rules = if matches!(url.scheme.as_str(), "http" | "https" | "file") { Rules::of(&r) } else { s.rules.clone() };
    if !matches!(url.scheme.as_str(), "http" | "https" | "file") {
        rules.embed_like(&s.rules);
    }
    if s.rules.insecure {
        rules.embed_like(&Default::default());
    }
    if !s.shared && rules.embed == Embed::Any && (s.place.embed != Embed::Any || s.place.watch != Embed::Any) {
        s.owner.0.send(Kind::Worker(s.owner.1), Payload::Worker(WorkerEvent::Unwelcome(s.url.clone())));
    }
    if !s.shared && s.place.embed != Embed::Any && rules.embed == Embed::Any {
        return Err("it does not say what it lets in".into());
    }
    rules.isolated = if s.shared { rules.embed != Embed::Any } else { s.rules.isolated };
    rules.insecure = s.rules.insecure;
    rules.cluster = s.rules.cluster.clone();
    rules.upgrade = s.place.upgrade;
    if !s.shared {
        rules.features = s.rules.features.clone();
    }
    Ok((url, rustium_net::decode_css(&r.body, "text/plain; charset=utf-8", None), rules))
}

fn run(s: Start, kill: Arc<AtomicBool>, ready: Option<Result<Response, String>>, tx: Sender<Reply>, rx: &Receiver<Reply>) {
    let side = Side { kill: kill.clone(), shared: s.shared, closing: false, owner: s.owner.clone(), service: None };
    let forget = |s: &Start| {
        if s.shared {
            known().retain(|_, k| !Arc::ptr_eq(&k.kill, &kill));
        }
    };
    let deliver = tx.clone();
    let env = Shared::new(s.fetcher.sharing(move |r| drop(deliver.send(r))));
    let loadid = env.new_load();
    let (url, code, rules) = match load(&s, loadid, ready) {
        Ok(l) => l,
        Err(e) => {
            forget(&s);
            post::close(s.port);
            return side.tell(WorkerEvent::Failed(e));
        }
    };
    let mut c = Core::new(loadid, &url, &crate::core::Markup::html(""), true, Viewport::default(), &env);
    while c.parse().is_some_and(|s| s != rustium_html::Step::Done) {}
    c.tasks.clear();
    c.after.clear();
    c.origin = s.origin.clone();
    c.around = s.place.around.clone();
    c.strict = s.place.strict;
    (c.rules, c.rules.sandbox) = (rules, None);
    c.js.scripts.finish();
    c.js.scripts.module_cors = s.cors;
    c.worker = Some(Box::new(side));
    c.seat = crate::service::arrive(&c, if s.shared { "sharedworker" } else { "worker" }, "none", Some(s.owner.0.load), None);
    let mut vm = Box::new(Vm::new());
    vm.set_stack_size(STACK - (8 << 20));
    let deliver = tx.clone();
    vm.wake = Some(Arc::new(move || drop(deliver.send(crate::fetcher::Reply { load: loadid, kind: Kind::Wake, result: Err(String::new()) }))));
    vm.host = Some(Box::new(c));
    js::install(&mut vm);
    let vm = &mut *vm;
    let args = [Value::Num(s.shared as u8 as f64), Value::Bool(s.module), vm.new_str(s.name.as_str())];
    if let Err(e) = js::hosted(vm, "workerScope", &args) {
        let e = vm.error_text(e);
        eprintln!("rustium: a worker failed to start: {e}");
    }
    let port = [Value::Num(s.port as f64)];
    if !s.shared {
        let _ = js::hosted(vm, "workerPort", &port);
    }
    let mut waiting = vec![s.port];
    let mut root = None;
    if s.module {
        root = Some(script::start_module(vm, &url, &code));
    } else {
        vm.release(0);
        js::enter(vm);
        let this = Value::Obj(vm.global_this);
        match vm.compile_script(Vm::new_source(&code, &url.to_string(), 1)) {
            Ok(f) => {
                vm.keep(Value::Obj(f));
                if let Err(e) = vm.call(Value::Obj(f), this, &[]) {
                    js::report(vm, e);
                }
            }
            Err(e) => {
                forget(&s);
                post::close(s.port);
                let e = vm.error_text(e);
                if let Some(w) = &core(vm).worker {
                    w.tell(WorkerEvent::Failed(e));
                }
                return;
            }
        }
        checkpoint(vm);
        vm.release(0);
    }
    let mut begun = false;
    loop {
        if let Some(m) = root {
            match script::run_module(vm, m, false) {
                script::Outcome::Waiting => {}
                script::Outcome::Done => root = None,
                script::Outcome::Failed(e) => {
                    forget(&s);
                    post::close(s.port);
                    if let Some(w) = &core(vm).worker {
                        w.tell(WorkerEvent::Failed(e));
                    }
                    return;
                }
            }
        }
        if root.is_none() {
            if !std::mem::replace(&mut begun, true) {
                if let Some(w) = &core(vm).worker {
                    w.tell(WorkerEvent::Started);
                }
            }
            for p in waiting.drain(..) {
                if let Err(e) = js::hosted(vm, "connect", &[Value::Num(p as f64)]) {
                    js::report(vm, e);
                }
                checkpoint(vm);
            }
        }
        if !is_over(vm) {
            js::tick(vm);
        }
        pass_on_messages(vm);
        if is_over(vm) {
            break;
        }
        let mut next = match js::next_wake(js::core_ref(vm)) {
            Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                Ok(r) => Some(r),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(r) => Some(r),
                Err(_) => break,
            },
        };
        // Timers must get their turn too.
        let since = Instant::now();
        while let Some(r) = next {
            if is_over(vm) {
                break;
            }
            vm.release(0);
            js::enter(vm);
            match r.kind {
                Kind::Wake => {}
                Kind::Connect(p) => waiting.push(p),
                _ => crate::page::deliver(vm, r),
            }
            next = if since.elapsed().as_millis() < 10 { rx.try_recv().ok() } else { None };
        }
    }
    forget(&s);
}

pub(crate) fn is_over(vm: &mut Vm) -> bool {
    core(vm).worker.as_ref().is_some_and(|w| w.closing || w.is_killed())
}

/// The console of a worker is that of its page.
pub(crate) fn pass_on_messages(vm: &mut Vm) {
    let core = core(vm);
    core.actions.clear();
    let Some(w) = &core.worker else { return };
    core.console.drain(..).for_each(|(level, text)| w.tell(WorkerEvent::Log(level, text)));
}

/// `close()` in a worker: what runs now is the last thing that does.
pub(crate) fn close(vm: &mut Vm) {
    let core = core(vm);
    if let Some(w) = &mut core.worker {
        w.closing = true;
    }
    core.tasks.clear();
    js(vm).timers.stop();
}
