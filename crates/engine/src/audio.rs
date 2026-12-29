//! Audio contexts: a graph of nodes for each, and the thread that works it
//! out and runs the scripts of worklets. The classes are in the boot code
//! (`7-audio.js`), which asks for things by lists of plain values.

use crate::core::{Core, Shared};
use crate::fetcher::{Kind as Load, LoadId, Payload, Reply};
use crate::js::{self, core};
use crate::policy::Rules;
use crate::post::{Address, Item};
use crate::worker::{self, Side};
use rustium_audio::*;
use rustium_js::vm::Vm;
use rustium_js::heap::Value;
use rustium_url::Url;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// What a page has: its contexts, and sound on its way to elsewhere.
#[derive(Default)]
pub(crate) struct Audio {
    contexts: Vec<Option<Context>>,
    pub taps: Vec<Arc<Mutex<Tap>>>,
    /// In a worklet, whom it belongs to, the number of the context, and the
    /// frame that comes next.
    home: Option<(Address, usize, Arc<AtomicU64>)>,
}
impl Audio {
    /// Whether this is the world of a worklet.
    pub fn is_world(&self) -> bool {
        self.home.is_some()
    }
}
struct Context {
    graph: Arc<Mutex<Graph>>,
    orders: Sender<Order>,
    /// Its thread, which begins once there is something to do.
    life: Option<(Life, Receiver<Order>)>,
}
impl Context {
    fn order(&mut self, o: Order) {
        if let Some((l, rx)) = self.life.take() {
            // Scripts of worklets run there.
            if std::thread::Builder::new().name("audio".into()).stack_size(worker::STACK).spawn(move || l.live(&rx)).is_err() {
                eprintln!("rustium: no thread for sound");
            }
        }
        let _ = self.orders.send(o);
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        let _ = self.orders.send(Order::Quit);
    }
}

enum Order {
    Quit,
    /// Changes whether it runs, and says so with a number.
    Run(bool, f64),
    Close(f64),
    /// Works out what is left of an offline context up to a frame.
    Render(u64),
    /// Stops before a frame until it is told to go on.
    Pause(u64, f64),
    /// Whether anything is to be heard.
    Mute(bool),
    /// The script of a node has done its part.
    Answered,
    Module { number: f64, url: String, home: Box<Home> },
    /// Makes the processor of a node.
    Make { node: u32, name: Item, options: Vec<Item>, port: u64 },
    Reply(Reply),
}
/// What the scripts of a worklet have from their page.
struct Home {
    url: Url,
    origin: String,
    rules: Rules,
    fetcher: crate::fetcher::Fetcher,
    omits: bool,
    /// The port of the world itself.
    port: u64,
}

fn locked(g: &Mutex<Graph>) -> MutexGuard<'_, Graph> {
    g.lock().unwrap_or_else(|e| e.into_inner())
}
fn word(s: &str) -> Item {
    Item::Latin(s.bytes().collect())
}

/// The arguments of a request, one after the other.
struct Args(std::vec::IntoIter<Item>);
impl Args {
    fn next(&mut self) -> Item {
        self.0.next().unwrap_or(Item::Undefined)
    }
    fn num(&mut self) -> f64 {
        match self.next() {
            Item::Num(n) => n,
            Item::Bool(b) => b as u8 as f64,
            _ => 0.0,
        }
    }
    /// Nothing if it is undefined.
    fn maybe(&mut self) -> Option<f64> {
        match self.next() {
            Item::Num(n) => Some(n),
            _ => None,
        }
    }
    fn int(&mut self) -> usize {
        self.num() as usize
    }
    fn yes(&mut self) -> bool {
        matches!(self.next(), Item::Bool(true))
    }
    fn text(&mut self) -> String {
        match self.next() {
            Item::Latin(b) => b.iter().map(|&b| b as char).collect(),
            Item::Text(t) => String::from_utf16_lossy(&t),
            _ => String::new(),
        }
    }
    fn floats(&mut self) -> Vec<f32> {
        match self.next() {
            Item::Bytes(b) => floats(&b),
            _ => Vec::new(),
        }
    }
    fn doubles(&mut self) -> Vec<f64> {
        match self.next() {
            Item::Bytes(b) => b.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap_or_default())).collect(),
            _ => Vec::new(),
        }
    }
}
fn floats(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap_or_default())).collect()
}
fn bytes(l: &[f32]) -> Item {
    Item::Bytes(l.iter().flat_map(|x| x.to_le_bytes()).collect())
}

/// Does what the boot code asks for.
pub(crate) fn call(vm: &mut Vm, items: Vec<Item>) -> Vec<Item> {
    let core = core(vm);
    let mut a = Args(items.into_iter());
    let op = a.text();
    match op.as_str() {
        "open" => return vec![Item::Num(open(core, &mut a) as f64)],
        "decode" => {
            decode(core, &mut a);
            return Vec::new();
        }
        "tap" => {
            core.audio.taps.push(Default::default());
            return vec![Item::Num(core.audio.taps.len() as f64 - 1.0)];
        }
        // A worklet tells its page something.
        "tell" => {
            if let Some((to, id, _)) = &core.audio.home {
                let mut l = vec![Item::Num(*id as f64)];
                l.extend(a.0);
                to.send(Load::Audio, Payload::News(l));
            }
            return Vec::new();
        }
        "now" => return vec![Item::Num(core.audio.home.as_ref().map_or(0, |h| h.2.load(Ordering::Relaxed)) as f64)],
        _ => {}
    }
    if op == "divert" {
        if let Some(t) = core.audio.taps.get(a.int()).cloned() {
            js::divert(core, a.num() as u32, t);
        }
        return Vec::new();
    }
    let id = a.int();
    if op == "drop" {
        core.audio.contexts.get_mut(id).map(Option::take);
        return Vec::new();
    }
    let home = (op == "module").then(|| Home { url: core.source_url(), origin: core.origin.clone(), rules: core.rules.clone(), fetcher: core.env.fetcher.clone(), omits: false, port: 0 });
    let taps = if op == "add" { core.audio.taps.clone() } else { Vec::new() };
    let Some(Some(c)) = core.audio.contexts.get_mut(id) else { return Vec::new() };
    match op.as_str() {
        "run" => c.order(Order::Run(a.yes(), a.num())),
        "close" => c.order(Order::Close(a.num())),
        "render" => c.order(Order::Render(a.num() as u64)),
        "pause" => c.order(Order::Pause(a.num() as u64, a.num())),
        "mute" => c.order(Order::Mute(a.yes())),
        "module" => {
            let (number, url) = (a.num(), a.text());
            if let Some(mut home) = home {
                (home.omits, home.port) = (a.yes(), a.num() as u64);
                c.order(Order::Module { number, url, home: Box::new(home) });
            }
        }
        "make" => {
            let (node, name, port) = (a.num() as u32, a.next(), a.num() as u64);
            c.order(Order::Make { node, name, options: a.0.collect(), port });
        }
        "add" => {
            let kind = a.text();
            let (inputs, outputs, params) = (a.int(), a.int(), a.floats());
            let params = params.chunks_exact(5).map(|p| Param::new(p[0], p[1], p[2], p[3] != 0.0).starting(p[4])).collect();
            let kind = make(&taps, &kind, &mut a);
            return vec![Item::Num(locked(&c.graph).add(kind, inputs, outputs, params) as f64)];
        }
        _ => {
            let answered = op == "answer";
            let mut graph = locked(&c.graph);
            graph.enter();
            let out = act(&mut graph, &op, &mut a);
            drop(graph);
            if answered {
                c.order(Order::Answered);
            }
            return out;
        }
    }
    Vec::new()
}

/// A new node by its name.
fn make(taps: &[Arc<Mutex<Tap>>], kind: &str, a: &mut Args) -> Kind {
    match kind {
        "gain" => Kind::Gain,
        "constant" => Kind::Constant(Default::default()),
        "oscillator" => Kind::Oscillator(Default::default(), Oscillator::new(Tone::Sine)),
        "player" => Kind::Player(Default::default(), Default::default()),
        "biquad" => Kind::Biquad(Biquad::new()),
        "iir" => Kind::Iir(Iir::new(a.doubles(), a.doubles())),
        "delay" => Kind::Delay(Delay::new(a.num())),
        "compressor" => Kind::Compressor(Compressor::new()),
        "convolver" => Kind::Convolver(Room::default()),
        "shaper" => Kind::Shaper(Shaper::default()),
        "stereo" => Kind::Stereo,
        "panner" => Kind::Panner(Default::default()),
        "splitter" => Kind::Splitter,
        "merger" => Kind::Merger,
        "script" => Kind::Script(Script::new(a.int(), a.int(), a.int())),
        "worklet" => Kind::Worklet { channels: a.floats().iter().map(|&c| c as usize).collect(), alive: true, failed: false },
        "analyser" => Kind::Analyser(Default::default()),
        "record" => Kind::Record(taps.get(a.int()).cloned().unwrap_or_default()),
        "stream" => {
            let t = taps.get(a.int()).cloned().unwrap_or_default();
            let end = t.lock().map_or(0, |t| t.end());
            Kind::Stream(t, end)
        }
        _ => Kind::Gain,
    }
}

/// What concerns the graph alone.
fn act(g: &mut Graph, op: &str, a: &mut Args) -> Vec<Item> {
    let (rate, now) = (g.rate, g.now);
    match op {
        "time" => return vec![Item::Num(now as f64 / rate)],
        "connect" | "cut" => {
            let (from, output, to, input, param) = (a.num() as u32, a.num() as u32, a.num() as u32, a.int(), a.yes());
            if op == "cut" { g.disconnect(from, output, to, input, param) } else { g.connect(from, output, to, input, param) }
            return Vec::new();
        }
        _ => {}
    }
    let id = a.num() as u32;
    if op == "release" {
        g.release(id);
        return Vec::new();
    }
    let Some(n) = g.node(id) else { return Vec::new() };
    match op {
        "param" => {
            let i = a.int();
            let Some(p) = n.params.get_mut(i) else { return Vec::new() };
            let what = a.text();
            let result = match what.as_str() {
                "value" => p.set(a.num() as f32, now, rate),
                "fine" => {
                    p.fine = a.yes();
                    Ok(())
                }
                "list" => p.plan(Plan::List(a.floats(), a.num(), a.num()), now, rate),
                w => {
                    let (x, y, z) = (a.num(), a.num(), a.num());
                    p.plan(
                        match w {
                            "set" => Plan::Set(x as f32, y),
                            "line" => Plan::Line(x as f32, y),
                            "curve" => Plan::Curve(x as f32, y),
                            "near" => Plan::Near(x as f32, y, z),
                            "cancel" => Plan::Cancel(x),
                            _ => Plan::Hold(x),
                        },
                        now,
                        rate,
                    )
                }
            };
            return vec![Item::Bool(result.is_ok())];
        }
        "value" => return vec![Item::Num(n.params.get(a.int()).map_or(0.0, |p| p.value()) as f64)],
        "shape" => {
            n.channels = a.int();
            n.count = [Count::Max, Count::ClampedMax, Count::Explicit][a.int().min(2)];
            n.meaning = [Meaning::Speakers, Meaning::Discrete][a.int().min(1)];
        }
        "start" | "stop" => {
            let when = frames(a.num(), rate).max(now as f64);
            let (offset, duration) = (a.maybe(), a.maybe());
            if let Kind::Constant(s) | Kind::Oscillator(s, _) | Kind::Player(s, _) = &mut n.kind {
                if op == "stop" {
                    s.stop = Some(when);
                    return Vec::new();
                }
                s.start = Some(when);
            }
            if let Kind::Player(_, p) = &mut n.kind {
                (p.offset, p.duration) = (offset.unwrap_or(0.0), duration);
            }
        }
        "answer" => {
            if let Kind::Script(s) = &mut n.kind {
                let mut l = Vec::new();
                while let Some(Item::Bytes(b)) = a.0.next() {
                    l.push(floats(&b));
                }
                s.answer(l);
            }
        }
        "look" => {
            if let Kind::Analyser(s) = &mut n.kind {
                return vec![match a.int() {
                    0 => bytes(&s.wave()),
                    1 => Item::Bytes(s.wave().iter().map(|x| (128.0 * (1.0 + x)).clamp(0.0, 255.0) as u8).collect()),
                    2 => bytes(&s.spectrum(now)),
                    _ => Item::Bytes(s.spectrum(now).iter().map(|&x| s.as_byte(x)).collect()),
                }];
            }
        }
        "respond" => {
            let at = a.floats();
            let (b, a): (Vec<f64>, Vec<f64>) = match &n.kind {
                Kind::Biquad(f) => {
                    let c = f.coefficients([0, 1, 2, 3].map(|i| n.params[i].value()), rate);
                    (c[..3].into(), vec![1.0, c[3], c[4]])
                }
                Kind::Iir(f) => (f.b.clone(), f.a.clone()),
                _ => return Vec::new(),
            };
            let (gain, phase): (Vec<f32>, Vec<f32>) = at.iter().map(|&f| response(&b, &a, f as f64, rate)).unzip();
            return vec![bytes(&gain), bytes(&phase)];
        }
        "reduction" => {
            if let Kind::Compressor(c) = &n.kind {
                return vec![Item::Num(c.reduction as f64)];
            }
        }
        "set" => set(n, a, rate),
        _ => {}
    }
    Vec::new()
}

/// Changes a setting of a node.
fn set(n: &mut Node, a: &mut Args, rate: f64) {
    let what = a.text();
    match (&mut n.kind, what.as_str()) {
        (Kind::Biquad(f), _) => {
            use Shape::*;
            f.shape = [Lowpass, Highpass, Bandpass, Lowshelf, Highshelf, Peaking, Notch, Allpass][a.int().min(7)];
        }
        (Kind::Oscillator(_, o), "wave") => o.tone = Tone::Wave(Arc::new(Wave::new(&a.floats(), &a.floats(), a.yes(), rate as f32))),
        (Kind::Oscillator(_, o), _) => {
            let rate = rate as f32;
            o.tone = match a.int() {
                1 => Tone::Wave(Arc::new(Wave::square(rate))),
                2 => Tone::Wave(Arc::new(Wave::sawtooth(rate))),
                3 => Tone::Wave(Arc::new(Wave::triangle(rate))),
                _ => Tone::Sine,
            };
        }
        (Kind::Player(_, p), "buffer") => p.clip = clip(a).map(Arc::new),
        (Kind::Player(_, p), _) => (p.repeat, p.loop_start, p.loop_end) = (a.yes(), a.num(), a.num()),
        (Kind::Convolver(r), _) => {
            let normalize = a.yes();
            *r = clip(a).map_or_else(Room::default, |c| Room::new(&c.channels, c.rate, normalize));
        }
        (Kind::Shaper(s), "curve") => s.curve = Some(a.floats()).filter(|l| !l.is_empty()),
        (Kind::Shaper(s), _) => s.times = a.int(),
        (Kind::Panner(p), _) => {
            let s = &mut p.setting;
            s.head = a.yes();
            s.falloff = [Falloff::Linear, Falloff::Inverse, Falloff::Exponential][a.int().min(2)];
            (s.near, s.far, s.rolloff) = (a.num(), a.num(), a.num());
            (s.inner, s.outer, s.outside) = (a.num(), a.num(), a.num());
        }
        (Kind::Analyser(s), _) => {
            s.resize(a.int());
            (s.low, s.high, s.smoothing) = (a.num(), a.num(), a.num());
        }
        _ => {}
    }
}
fn clip(a: &mut Args) -> Option<Clip> {
    let rate = a.maybe()? as f32;
    let mut channels = Vec::new();
    while let Some(Item::Bytes(b)) = a.0.next() {
        channels.push(floats(&b));
    }
    Some(Clip { rate, channels })
}

fn open(core: &mut Core, a: &mut Args) -> usize {
    let (rate, channels, length, queue, quantum) = (a.num(), a.int(), a.maybe().map_or(u64::MAX, |n| n as u64), a.num(), a.int());
    let mut graph = Graph::new(rate, channels);
    graph.quantum = quantum.max(1);
    let graph = Arc::new(Mutex::new(graph));
    let (orders, rx) = channel();
    let id = core.audio.contexts.len();
    let to = Address { deliver: core.env.fetcher.deliver(), load: core.load };
    let life = Life { id, now: Default::default(), graph: graph.clone(), to, orders: orders.clone(), channels, length, queue };
    core.audio.contexts.push(Some(Context { graph, orders, life: Some((life, rx)) }));
    id
}

/// Makes samples out of a file, on another thread.
fn decode(core: &Core, a: &mut Args) {
    let (number, rate) = (a.num(), a.num());
    let Item::Bytes(file) = a.next() else { return };
    let to = Address { deliver: core.env.fetcher.deliver(), load: core.load };
    let work = move || {
        let mut l = vec![Item::Null, word("decoded"), Item::Num(number)];
        if let Some(s) = rustium_media::decode_all(&file) {
            for c in 0..s.channels {
                let one: Vec<f32> = s.samples.iter().skip(c).step_by(s.channels).copied().collect();
                l.push(bytes(&resample(one, s.rate as f64, rate)));
            }
        }
        to.send(Load::Audio, Payload::News(l));
    };
    let _ = std::thread::Builder::new().name("decode".into()).spawn(work);
}
/// Changes the rate, by a filter that lets through what both can have.
fn resample(x: Vec<f32>, from: f64, to: f64) -> Vec<f32> {
    if from == to {
        return x;
    }
    let step = from / to;
    let n = (x.len() as f64 / step).ceil() as usize;
    let cut = (1.0 / step).min(1.0);
    let half = (16.0 / cut).ceil();
    let kernel = |t: f64| {
        if t.abs() >= half {
            return 0.0;
        }
        let p = std::f64::consts::PI * t;
        let sinc = if t == 0.0 { cut } else { (p * cut).sin() / p };
        let w = p / half;
        sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
    };
    (0..n).map(|i| {
        let at = i as f64 * step;
        let (low, high) = ((at - half).ceil().max(0.0) as usize, ((at + half).floor() as usize).min(x.len().saturating_sub(1)));
        (low..=high).map(|k| x[k] as f64 * kernel(at - k as f64)).sum::<f64>() as f32
    }).collect()
}

/// The thread of a context.
struct Life {
    id: usize,
    graph: Arc<Mutex<Graph>>,
    to: Address,
    orders: Sender<Order>,
    now: Arc<AtomicU64>,
    channels: usize,
    /// How many frames an offline context has, and 0 if it is none.
    length: u64,
    /// How much sound is kept ready, in seconds.
    queue: f64,
}
/// The world of the scripts of worklets.
/// With how many frames they get at a time.
struct Scripts(Option<Box<Vm>>, usize);

impl Scripts {
    /// Calls something of the boot code in the world of the worklets.
    fn call(&mut self, name: &str, args: impl FnOnce(&mut Vm) -> Vec<Value>) {
        let Some(vm) = &mut self.0 else { return };
        vm.release(0);
        js::enter(vm);
        let args = args(vm);
        args.iter().for_each(|&a| vm.keep(a));
        if let Err(e) = js::hosted(vm, name, &args) {
            js::report(vm, e);
        }
        js::checkpoint(vm);
        vm.release(0);
    }
}
impl Host for Scripts {
    fn process(&mut self, node: u32, inputs: &[Bus], outputs: &mut [Bus], params: &[Values], now: u64) -> Option<bool> {
        let vm = &mut **self.0.as_mut()?;
        let mark = vm.mark();
        // How large everything is, then all samples in one piece.
        let quantum = self.1;
        let mut sizes = vec![quantum as f64, inputs.len() as f64];
        let mut data = Vec::new();
        for b in inputs {
            sizes.push(b.len() as f64);
            data.extend(b.0.iter().flatten().flat_map(|x| x.to_le_bytes()));
        }
        sizes.push(outputs.len() as f64);
        sizes.extend(outputs.iter().map(|b| b.len() as f64));
        for p in params {
            match p.steady() {
                Some(v) => {
                    sizes.push(1.0);
                    data.extend(v.to_le_bytes());
                }
                None => {
                    sizes.push(quantum as f64);
                    data.extend((0..quantum).flat_map(|i| p.at(i).to_le_bytes()));
                }
            }
        }
        let sizes = Value::Obj(vm.new_array(sizes.into_iter().map(Value::Num).collect()));
        vm.keep(sizes);
        let data = Value::Obj(vm.new_buffer(data));
        vm.keep(data);
        let out = js::hosted(vm, "workletRun", &[Value::Num(node as f64), Value::Num(now as f64), sizes, data]);
        let result = match out {
            Ok(Value::Null) => None,
            Ok(Value::Undefined) => Some(true),
            Ok(l) => {
                vm.keep(l);
                let l = vm.array_like(l).unwrap_or_default();
                for (to, v) in outputs.iter_mut().flat_map(|b| &mut b.0).zip(l.iter().skip(1)) {
                    let b = vm.view_bytes(*v).unwrap_or_default();
                    to.iter_mut().zip(floats(&b)).for_each(|(t, x)| *t = x);
                }
                Some(matches!(l.first(), Some(Value::Bool(true))))
            }
            Err(e) => {
                js::report(vm, e);
                None
            }
        };
        vm.release(mark);
        result
    }
}

enum State {
    Stopped,
    Running,
    Over,
}

impl Life {
    fn tell(&self, what: Vec<Item>) {
        let mut l = vec![Item::Num(self.id as f64)];
        l.extend(what);
        self.to.send(Load::Audio, Payload::News(l));
    }
    fn live(self, rx: &Receiver<Order>) {
        let _system = rustium_media::enter();
        let quantum = locked(&self.graph).quantum;
        let mut scripts = Scripts(None, quantum);
        let mut state = State::Stopped;
        let mut pauses: Vec<(u64, f64)> = Vec::new();
        let mut done = 0;
        let mut rendered: Vec<Vec<f32>> = Vec::new();
        // Up to where an offline context is to go.
        let mut jobs: VecDeque<u64> = VecDeque::new();
        let rate = locked(&self.graph).rate;
        let (mut speaker, mut mute, mut opened, mut paused) = (None, false, false, false);
        let mut ready: VecDeque<f32> = VecDeque::new();
        // Without a device it goes by the clock.
        let mut clock: Option<(Instant, u64)> = None;
        // What came while it waited for something else.
        let mut held: VecDeque<Order> = VecDeque::new();
        loop {
            let wait = match (&state, self.length) {
                (State::Running, 0) => Duration::from_millis(2),
                (State::Running, _) if !jobs.is_empty() => Duration::ZERO,
                _ => {
                    let wake = scripts.0.as_ref().and_then(|vm| js::next_wake(js::core_ref(vm)));
                    wake.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()))
                }
            };
            let mut next = match held.pop_front().map_or_else(|| rx.recv_timeout(wait), Ok) {
                Ok(o) => Some(o),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            while let Some(o) = next {
                match o {
                    Order::Quit => return,
                    Order::Run(..) if matches!(state, State::Over) => {}
                    Order::Run(on, number) => {
                        if on != matches!(state, State::Running) {
                            state = if on { State::Running } else { State::Stopped };
                            clock = None;
                            paused = false;
                            if let Some(s) = speaker.as_mut().filter(|_| !on) {
                                rustium_media::Speaker::stop(s, false);
                            }
                        }
                        self.tell(vec![word("done"), Item::Num(number)]);
                    }
                    Order::Close(number) => {
                        state = State::Over;
                        speaker = None;
                        self.tell(vec![word("done"), Item::Num(number)]);
                    }
                    Order::Render(to) => {
                        jobs.push_back(to);
                        if matches!(state, State::Stopped) && !paused {
                            state = State::Running;
                        }
                    }
                    Order::Pause(at, number) => {
                        pauses.push((at, number));
                        pauses.sort_by_key(|p| p.0);
                    }
                    Order::Mute(m) => {
                        mute = m;
                        (speaker, opened, clock) = (None, false, None);
                    }
                    Order::Answered => {}
                    Order::Module { number, url, home } => {
                        if scripts.0.is_none() {
                            scripts.0 = Some(self.begin(*home, rate, quantum));
                        }
                        scripts.call("workletAdd", |vm| vec![Value::Num(number), vm.new_str(url.as_str())]);
                    }
                    Order::Make { node, name, options, port } => {
                        scripts.call("workletMake", |vm| {
                            let name = js::from_items(vm, vec![name]);
                            vm.keep(name);
                            vec![Value::Num(node as f64), name, js::from_items(vm, options), Value::Num(port as f64)]
                        });
                    }
                    Order::Reply(r) => {
                        if let Some(vm) = &mut scripts.0 {
                            vm.release(0);
                            js::enter(vm);
                            crate::page::deliver(vm, r);
                        }
                    }
                }
                next = held.pop_front().or_else(|| rx.try_recv().ok());
            }
            if let Some(vm) = &mut scripts.0 {
                js::tick(vm);
                worker::pass_on_messages(vm);
            }
            if !matches!(state, State::Running) {
                continue;
            }
            if self.length > 0 {
                let now = locked(&self.graph).now;
                let Some(&to) = jobs.front() else { continue };
                if now >= to {
                    jobs.pop_front();
                    let over = now >= self.length;
                    let size = to as usize - done;
                    done = to as usize;
                    let mut l = vec![word("rendered"), Item::Bool(over)];
                    l.extend(rendered.drain(..).map(|c| bytes(&c[..size.min(c.len())])));
                    self.tell(l);
                    if over {
                        if scripts.0.is_none() {
                            return;
                        }
                        state = State::Over;
                    }
                    continue;
                }
                if let Some(i) = pauses.iter().position(|p| p.0 <= now) {
                    let (_, number) = pauses.remove(i);
                    state = State::Stopped;
                    paused = true;
                    self.tell(vec![word("paused"), Item::Num(number)]);
                    continue;
                }
                let bus = self.render(&mut scripts);
                rendered.resize(self.channels, Vec::new());
                rendered.iter_mut().zip(&bus.0).for_each(|(r, b)| r.extend(b));
                if !self.pass_on() {
                    continue;
                }
                // Scripts have all the time they need.
                loop {
                    match rx.recv_timeout(Duration::from_secs(10)) {
                        Ok(Order::Answered) | Err(_) => break,
                        Ok(Order::Quit) => return,
                        Ok(o) => held.push_back(o),
                    }
                }
                continue;
            }
            if !std::mem::replace(&mut opened, true) && !mute && !rustium_media::is_silent() {
                speaker = rustium_media::Speaker::open(rate as u32, self.channels as u16);
                if let Some(s) = &mut speaker {
                    s.queue = self.queue;
                }
            }
            match &mut speaker {
                Some(s) => {
                    let mut most = 64;
                    while ready.len() < 2 * quantum * self.channels || most > 0 && s.queued() + (ready.len() / self.channels) as f64 / rate < self.queue {
                        let bus = self.render(&mut scripts);
                        (0..quantum).for_each(|i| ready.extend(bus.0.iter().map(|c| c[i])));
                        most -= 1;
                        if most == 0 {
                            break;
                        }
                    }
                    s.play(&mut ready, 1.0, 1.0, 0.0);
                }
                None => {
                    let now = locked(&self.graph).now;
                    let (began, first) = *clock.get_or_insert((Instant::now(), now));
                    let due = first + (began.elapsed().as_secs_f64() * rate) as u64 + 2 * quantum as u64;
                    if due > now + rate as u64 {
                        // It has been held up for long.
                        clock = None;
                    }
                    for _ in 0..(due.saturating_sub(now) / quantum as u64).min(100) {
                        self.render(&mut scripts);
                    }
                }
            }
            self.pass_on();
        }
    }
    fn render(&self, scripts: &mut Scripts) -> Bus {
        let (bus, now) = {
            let mut g = locked(&self.graph);
            let bus = g.render(scripts).clone();
            (bus, g.now)
        };
        self.now.store(now, Ordering::Relaxed);
        if let Some(vm) = &mut scripts.0 {
            js::checkpoint(vm);
        }
        bus
    }
    /// Tells the page what has happened. Returns whether a script has to do
    /// something.
    fn pass_on(&self) -> bool {
        let (news, rate) = {
            let mut g = locked(&self.graph);
            (std::mem::take(&mut g.news), g.rate)
        };
        let mut asked = false;
        for n in news {
            match n {
                News::Ended(n) => self.tell(vec![word("ended"), Item::Num(n as f64)]),
                News::Script { node, input, at } => {
                    asked = true;
                    let mut l = vec![word("script"), Item::Num(node as f64), Item::Num(at as f64 / rate)];
                    l.extend(input.iter().map(|c| bytes(c)));
                    self.tell(l);
                }
            }
        }
        asked
    }
    /// Makes the world for the scripts of worklets.
    fn begin(&self, home: Home, rate: f64, quantum: usize) -> Box<Vm> {
        let to = self.orders.clone();
        let env = Shared::new(home.fetcher.sharing(move |r| drop(to.send(Order::Reply(r)))));
        let load: LoadId = env.new_load();
        let mut c = Core::new(load, &home.url, &crate::core::Markup::html(""), true, Default::default(), &env);
        while c.parse().is_some_and(|s| s != rustium_html::Step::Done) {}
        c.tasks.clear();
        c.after.clear();
        c.origin = home.origin;
        (c.rules, c.rules.sandbox) = (home.rules, None);
        c.js.scripts.finish();
        c.js.scripts.module_cors = if home.omits { crate::core::Cors::Omit } else { crate::core::Cors::SameOrigin };
        c.audio.home = Some((self.to.clone(), self.id, self.now.clone()));
        let mut side = Side::service(0, Arc::new(AtomicBool::new(false)), self.to.clone());
        side.service = None;
        c.worker = Some(Box::new(side));
        let mut vm = Box::new(Vm::new());
        vm.set_stack_size(worker::STACK - (8 << 20));
        vm.host = Some(Box::new(c));
        js::install(&mut vm);
        if let Err(e) = js::hosted(&mut vm, "workletScope", &[Value::Num(rate), Value::Num(home.port as f64), Value::Num(quantum as f64)]) {
            let e = vm.error_text(e);
            eprintln!("rustium: a worklet failed to start: {e}");
        }
        vm.release(0);
        vm
    }
}
