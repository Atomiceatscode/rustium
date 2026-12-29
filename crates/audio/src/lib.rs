//! The sounds that scripts make: a graph of nodes that is worked out one
//! quantum at a time (Web Audio API §2.4). What scripts see of it is in the
//! boot code of the engine.

pub mod bus;
mod fft;
mod filter;
mod level;
mod param;
mod source;
mod space;
mod wave;

pub use bus::{Block, Bus, Meaning};
pub use fft::Fft;
pub use filter::{response, Biquad, Iir, Room, Shape};
pub use level::{Analyser, Compressor};
pub use param::{frames, Overlaps, Param, Plan, Values};
pub use source::{Clip, Player, Schedule, Tap};
pub use space::{Falloff, Panner, Setting};
pub use wave::{Oscillator, Shaper, Tone, Wave};

use std::sync::{Arc, Mutex};

thread_local!(static QUANTUM: std::cell::Cell<usize> = const { std::cell::Cell::new(128) });
/// How many frames are worked out at a time, on this thread for now.
#[inline]
pub(crate) fn q() -> usize {
    QUANTUM.get()
}
pub(crate) fn zeros() -> Vec<f32> {
    vec![0.0; q()]
}

/// `channelCountMode`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Count {
    Max,
    ClampedMax,
    Explicit,
}

pub enum Kind {
    Destination,
    Listener,
    Gain,
    Constant(Schedule),
    Oscillator(Schedule, Oscillator),
    Player(Schedule, Player),
    Biquad(Biquad),
    Iir(Iir),
    Delay(Delay),
    Compressor(Compressor),
    Convolver(Room),
    Shaper(Shaper),
    Stereo,
    Panner(Panner),
    Splitter,
    Merger,
    Analyser(Box<Analyser>),
    Script(Script),
    /// Worked out by a script, which says how many channels each output has.
    Worklet { channels: Vec<usize>, alive: bool, failed: bool },
    /// Sound from elsewhere, and how far it has been read.
    Stream(Arc<Mutex<Tap>>, u64),
    /// Sound for elsewhere.
    Record(Arc<Mutex<Tap>>),
}

pub struct Node {
    pub kind: Kind,
    /// Who is connected to each input, by the number of an output.
    pub inputs: Vec<Vec<(u32, u32)>>,
    pub outputs: Vec<Bus>,
    pub params: Vec<Param>,
    pub channels: usize,
    pub count: Count,
    pub meaning: Meaning,
    /// No script can reach it any more.
    released: bool,
}

/// `ScriptProcessorNode`: hands over what comes in when it has enough.
pub struct Script {
    pub size: usize,
    input: Vec<Vec<f32>>,
    /// What is played now, and what the script has made for the next turn.
    playing: Vec<Vec<f32>>,
    next: Option<Vec<Vec<f32>>>,
    at: usize,
}
impl Script {
    pub fn new(size: usize, inputs: usize, outputs: usize) -> Script {
        Script { size, input: vec![vec![0.0; size]; inputs], playing: vec![vec![0.0; size]; outputs], next: None, at: 0 }
    }
    pub fn answer(&mut self, l: Vec<Vec<f32>>) {
        self.next = Some(l);
    }
}

pub struct Delay {
    /// The longest that was asked for, in frames.
    most: f64,
    /// What came in, one line for each channel.
    past: Vec<Vec<f32>>,
    at: usize,
    /// For how many quanta nothing has come.
    idle: usize,
    /// It is part of a circle, where a quantum is the least.
    circle: bool,
}
impl Delay {
    pub fn new(most: f64) -> Delay {
        Delay { most, past: Vec::new(), at: 0, idle: 0, circle: false }
    }
    fn length(&self) -> usize {
        (self.most.ceil() as usize + 2 * q() + 2).next_multiple_of(q())
    }
    fn write(&mut self, x: &Bus) {
        let length = self.length();
        if x.is_empty() {
            self.idle += 1;
            if self.idle > length / q() {
                self.past.clear();
            }
        } else {
            self.idle = 0;
            while self.past.len() < x.len() {
                // One channel counts for both sides.
                let more = if self.past.len() == 1 { self.past[0].clone() } else { vec![0.0; length] };
                self.past.push(more);
            }
        }
        let x = if x.len() < self.past.len() { x.mixed(self.past.len(), Meaning::Speakers) } else { x.clone() };
        for (c, p) in self.past.iter_mut().enumerate() {
            p[self.at..self.at + q()].copy_from_slice(x.0.get(c).unwrap_or(&zeros()));
        }
    }
    fn read(&self, time: &Values, rate: f64) -> Bus {
        let length = self.length();
        let mut out = Bus::silent(self.past.len());
        let least = if self.circle { q() as f64 } else { 0.0 };
        for i in 0..q() {
            let late = (time.at(i) as f64 * rate).clamp(0.0, self.most).max(least);
            let late = if (late - late.round()).abs() < 1e-3 { late.round() } else { late };
            let whole = late.floor();
            let f = (late - whole) as f32;
            let newest = self.at + i + length - whole as usize;
            for (o, p) in out.0.iter_mut().zip(&self.past) {
                let a = p[newest % length];
                o[i] = if f == 0.0 { a } else { a * (1.0 - f) + p[(newest - 1) % length] * f };
            }
        }
        out
    }
    fn go_on(&mut self) {
        self.at = (self.at + q()) % self.length();
    }
}

/// Something that the owner of a graph should know.
pub enum News {
    Ended(u32),
    /// A script node wants this to be worked on, for a time in frames.
    Script { node: u32, input: Vec<Vec<f32>>, at: u64 },
}

/// Who runs the scripts of worklets. Returns whether a node wants to go on
/// without input, or nothing if it has failed.
pub trait Host {
    fn process(&mut self, node: u32, inputs: &[Bus], outputs: &mut [Bus], params: &[Values], now: u64) -> Option<bool>;
}
/// One that has none.
pub struct Nobody;
impl Host for Nobody {
    fn process(&mut self, _: u32, _: &[Bus], _: &mut [Bus], _: &[Values], _: u64) -> Option<bool> {
        Some(true)
    }
}

pub struct Graph {
    /// How many frames are worked out at a time.
    pub quantum: usize,
    pub rate: f64,
    /// The frame where the next quantum starts.
    pub now: u64,
    nodes: Vec<Option<Node>>,
    order: Vec<u32>,
    /// Delays that write after everything else.
    circles: Vec<u32>,
    stale: bool,
    pub news: Vec<News>,
    /// The parameters of the listener in this quantum.
    ears: Vec<Values>,
}

pub const DESTINATION: u32 = 0;
pub const LISTENER: u32 = 1;

impl Graph {
    pub fn new(rate: f64, channels: usize) -> Graph {
        let mut g = Graph { rate, quantum: 128, now: 0, nodes: Vec::new(), order: Vec::new(), circles: Vec::new(), stale: true, news: Vec::new(), ears: Vec::new() };
        let d = g.add(Kind::Destination, 1, 1, Vec::new());
        if let Some(n) = g.node(d) {
            (n.channels, n.count) = (channels, Count::Explicit);
        }
        let big = f32::MAX;
        let ears = [0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0].map(|v| Param::new(v, -big, big, true));
        g.add(Kind::Listener, 0, 0, ears.into());
        g
    }
    pub fn add(&mut self, kind: Kind, inputs: usize, outputs: usize, params: Vec<Param>) -> u32 {
        self.stale = true;
        let node = Node { kind, inputs: vec![Vec::new(); inputs], outputs: vec![Bus::default(); outputs], params, channels: 2, count: Count::Max, meaning: Meaning::Speakers, released: false };
        // Numbers of those that are gone are not used again.
        self.nodes.push(Some(node));
        self.nodes.len() as u32 - 1
    }
    pub fn node(&mut self, n: u32) -> Option<&mut Node> {
        self.nodes.get_mut(n as usize)?.as_mut()
    }
    fn list(&mut self, to: u32, input: usize, param: bool) -> Option<&mut Vec<(u32, u32)>> {
        self.stale = true;
        let n = self.node(to)?;
        if param { n.params.get_mut(input).map(|p| &mut p.inputs) } else { n.inputs.get_mut(input) }
    }
    /// Connects an output to an input, or to a parameter.
    pub fn connect(&mut self, from: u32, output: u32, to: u32, input: usize, param: bool) {
        if let Some(l) = self.list(to, input, param).filter(|l| !l.contains(&(from, output))) {
            l.push((from, output));
        }
    }
    pub fn disconnect(&mut self, from: u32, output: u32, to: u32, input: usize, param: bool) {
        if let Some(l) = self.list(to, input, param) {
            l.retain(|x| *x != (from, output));
        }
    }
    /// No script can reach a node any more: it goes once it has nothing to do.
    pub fn release(&mut self, n: u32) {
        if let Some(n) = self.node(n) {
            n.released = true;
        }
    }

    fn sources(&self, n: u32) -> Vec<u32> {
        let Some(node) = &self.nodes[n as usize] else { return Vec::new() };
        let mut l: Vec<u32> = node.inputs.iter().flatten().chain(node.params.iter().flat_map(|p| &p.inputs)).map(|s| s.0).collect();
        if matches!(node.kind, Kind::Panner(_)) {
            l.push(LISTENER);
        }
        l
    }
    /// The same without what comes into the inputs of some.
    fn sources_but(&self, n: u32, cut: &[u32]) -> Vec<u32> {
        match self.nodes[n as usize].as_ref().filter(|_| cut.contains(&n)) {
            Some(node) => node.params.iter().flat_map(|p| &p.inputs).map(|s| s.0).collect(),
            None => self.sources(n),
        }
    }
    /// Groups of nodes that lead to each other, with those before them first
    /// (Tarjan's algorithm).
    fn groups(&self, cut: &[u32]) -> Vec<Vec<u32>> {
        let n = self.nodes.len();
        let (mut number, mut low, mut held) = (vec![0u32; n], vec![0u32; n], vec![false; n]);
        let (mut next, mut stack, mut out) = (1, Vec::new(), Vec::new());
        for root in 0..n as u32 {
            if number[root as usize] != 0 || self.nodes[root as usize].is_none() {
                continue;
            }
            let mut work = vec![(root, self.sources_but(root, cut), 0)];
            (number[root as usize], low[root as usize], held[root as usize]) = (next, next, true);
            next += 1;
            stack.push(root);
            while let Some((v, l, i)) = work.last_mut() {
                let v = *v;
                if let Some(&w) = l.get(*i) {
                    *i += 1;
                    let wi = w as usize;
                    if self.nodes[wi].is_none() {
                        continue;
                    }
                    if number[wi] == 0 {
                        (number[wi], low[wi], held[wi]) = (next, next, true);
                        next += 1;
                        stack.push(w);
                        work.push((w, self.sources_but(w, cut), 0));
                    } else if held[wi] {
                        low[v as usize] = low[v as usize].min(number[wi]);
                    }
                    continue;
                }
                work.pop();
                if let Some((p, ..)) = work.last() {
                    low[*p as usize] = low[*p as usize].min(low[v as usize]);
                }
                if low[v as usize] == number[v as usize] {
                    let mut group = Vec::new();
                    while let Some(w) = stack.pop() {
                        held[w as usize] = false;
                        group.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(group);
                }
            }
        }
        out
    }
    fn sort(&mut self) {
        self.stale = false;
        let turns = |g: &Graph, l: &[u32], cut: &[u32]| l.len() > 1 || g.sources_but(l[0], cut).contains(&l[0]);
        let groups = self.groups(&[]);
        self.circles = groups.iter().filter(|l| turns(self, l, &[])).flatten().copied().filter(|&n| matches!(self.nodes[n as usize], Some(Node { kind: Kind::Delay(_), .. }))).collect();
        for n in 0..self.nodes.len() {
            let circle = self.circles.contains(&(n as u32));
            if let Some(Node { kind: Kind::Delay(d), .. }) = &mut self.nodes[n] {
                d.circle = circle;
            }
        }
        let groups = if self.circles.is_empty() { groups } else { self.groups(&self.circles) };
        self.order.clear();
        for l in groups {
            let round = turns(self, &l, &self.circles);
            for n in l {
                if !round {
                    self.order.push(n);
                } else if let Some(n) = self.node(n) {
                    // Circles without a delay are silent.
                    n.outputs.iter_mut().for_each(|b| *b = Bus::default());
                }
            }
        }
    }

    /// Everything that comes into an input.
    fn gather(&self, n: &Node, sources: &[(u32, u32)]) -> Bus {
        let from: Vec<&Bus> = sources.iter().filter_map(|&(s, o)| self.nodes[s as usize].as_ref()?.outputs.get(o as usize)).filter(|b| !b.is_empty()).collect();
        if from.is_empty() {
            return Bus::default();
        }
        let most = from.iter().map(|b| b.len()).max().unwrap_or(1);
        let channels = match n.count {
            Count::Max => most,
            Count::ClampedMax => most.min(n.channels),
            Count::Explicit => n.channels,
        };
        let mut out = from[0].mixed(channels, n.meaning);
        from[1..].iter().for_each(|b| out.add(b, n.meaning));
        out
    }
    /// What nodes add to a parameter.
    fn added(&self, sources: &[(u32, u32)]) -> Option<Block> {
        let mut sum: Option<Block> = None;
        for &(s, o) in sources {
            let Some(b) = self.nodes[s as usize].as_ref().and_then(|s| s.outputs.get(o as usize)).filter(|b| !b.is_empty()) else { continue };
            let b = b.mixed(1, Meaning::Speakers).0.swap_remove(0);
            match &mut sum {
                Some(s) => s.iter_mut().zip(&b).for_each(|(s, x)| *s += x),
                None => sum = Some(b),
            }
        }
        sum
    }

    /// What is made on this thread now is for this graph.
    pub fn enter(&self) {
        QUANTUM.set(self.quantum);
    }

    /// Works out the next quantum. Returns what is to be heard.
    pub fn render(&mut self, host: &mut dyn Host) -> &Bus {
        self.enter();
        if self.stale {
            self.sort();
        }
        let (now, rate) = (self.now, self.rate);
        let order = std::mem::take(&mut self.order);
        let mut gone = Vec::new();
        for &id in &order {
            let Some(mut n) = self.nodes[id as usize].take() else { continue };
            let later = matches!(n.kind, Kind::Delay(Delay { circle: true, .. }));
            let inputs: Vec<Bus> = if later { Vec::new() } else { n.inputs.iter().map(|l| self.gather(&n, l)).collect() };
            let mut params = std::mem::take(&mut n.params);
            let values: Vec<Values> = params.iter_mut().map(|p| {
                let sum = self.added(&p.inputs);
                p.quantum(now, sum.as_deref())
            }).collect();
            n.params = params;
            if id == LISTENER {
                self.ears = values;
            } else {
                let mut place = Place { id, now, rate, ears: &self.ears, host, news: &mut self.news };
                if n.work(inputs, &values, &mut place) {
                    self.news.push(News::Ended(id));
                }
                if n.released && n.is_done() {
                    gone.push(id);
                }
            }
            self.nodes[id as usize] = Some(n);
        }
        self.order = order;
        for i in 0..self.circles.len() {
            let id = self.circles[i] as usize;
            let Some(mut n) = self.nodes[id].take() else { continue };
            // It may be connected to itself.
            let own = n.outputs[0].clone();
            let (inner, outer): (Vec<_>, Vec<_>) = n.inputs[0].iter().partition(|s| s.0 as usize == id);
            let mut x = self.gather(&n, &outer);
            if !inner.is_empty() && !own.is_empty() {
                if x.is_empty() {
                    x = own;
                } else {
                    x.add(&own, n.meaning);
                }
            }
            if let Kind::Delay(d) = &mut n.kind {
                d.write(&x);
                d.go_on();
            }
            self.nodes[id] = Some(n);
        }
        if !gone.is_empty() {
            self.stale = true;
            for &g in &gone {
                self.nodes[g as usize] = None;
            }
            for n in self.nodes.iter_mut().flatten() {
                n.inputs.iter_mut().chain(n.params.iter_mut().map(|p| &mut p.inputs)).for_each(|l| l.retain(|s| !gone.contains(&s.0)));
            }
        }
        self.now += q() as u64;
        match &self.nodes[DESTINATION as usize] {
            Some(d) => &d.outputs[0],
            None => unreachable!("the destination stays"),
        }
    }
}

/// Where and when a node works.
struct Place<'a> {
    id: u32,
    now: u64,
    rate: f64,
    ears: &'a [Values],
    host: &'a mut dyn Host,
    news: &'a mut Vec<News>,
}

impl Node {
    fn is_done(&self) -> bool {
        let connected = self.inputs.iter().any(|l| !l.is_empty());
        match &self.kind {
            Kind::Constant(s) | Kind::Oscillator(s, _) | Kind::Player(s, _) => s.done || s.start.is_none(),
            Kind::Script(_) | Kind::Destination | Kind::Listener | Kind::Stream(..) => false,
            Kind::Worklet { alive, failed, .. } => *failed || !connected && !alive,
            _ => !connected && self.outputs.iter().all(|b| b.is_empty()),
        }
    }
    /// Fills the outputs. Returns whether it has just come to its end.
    fn work(&mut self, mut inputs: Vec<Bus>, v: &[Values], p: &mut Place) -> bool {
        let (now, rate) = (p.now, p.rate);
        let first = |l: &mut Vec<Bus>| if l.is_empty() { Bus::default() } else { std::mem::take(&mut l[0]) };
        let mut ended = false;
        let out = match &mut self.kind {
            Kind::Listener => return false,
            Kind::Destination => {
                let b = first(&mut inputs);
                if b.is_empty() { Bus::silent(self.channels) } else { b }
            }
            Kind::Gain => {
                let mut b = first(&mut inputs);
                match v[0].steady() {
                    Some(1.0) => {}
                    Some(g) => b.0.iter_mut().flatten().for_each(|x| *x *= g),
                    None => b.0.iter_mut().for_each(|c| c.iter_mut().enumerate().for_each(|(i, x)| *x *= v[0].at(i))),
                }
                b
            }
            Kind::Constant(s) => {
                let b = s.span(now).map(|(from, to)| {
                    let mut b = Bus::silent(1);
                    (from..to).for_each(|i| b.0[0][i] = v[0].at(i));
                    b
                });
                ended = s.over();
                b.unwrap_or_default()
            }
            Kind::Oscillator(s, o) => {
                let b = s.span(now).map(|(from, to)| {
                    let mut b = Bus::silent(1);
                    // It may start between two frames.
                    let late = if s.running { 0.0 } else { s.start.map_or(0.0, |s| (now + from as u64) as f64 - s).clamp(0.0, 1.0) };
                    s.running = true;
                    o.run(&mut b.0[0], from, to, late, v, rate);
                    b
                });
                ended = s.over();
                b.unwrap_or_default()
            }
            Kind::Player(s, p) => {
                let b = p.run(s, v, now, rate);
                ended = s.over();
                b
            }
            Kind::Biquad(f) => f.run(&first(&mut inputs), v, rate),
            Kind::Iir(f) => f.run(&first(&mut inputs)),
            Kind::Delay(d) => {
                if d.circle {
                    d.read(&v[0], rate)
                } else {
                    d.write(&first(&mut inputs));
                    let b = d.read(&v[0], rate);
                    d.go_on();
                    b
                }
            }
            Kind::Compressor(c) => c.run(&first(&mut inputs), v, rate),
            Kind::Convolver(r) => r.run(&first(&mut inputs)),
            Kind::Shaper(s) => {
                let mut b = first(&mut inputs);
                if b.is_empty() && s.hums() {
                    b = Bus::silent(1);
                }
                for (c, x) in b.0.iter_mut().enumerate() {
                    *x = s.run(c, x);
                }
                b
            }
            Kind::Stereo => space::stereo(&first(&mut inputs), &v[0]),
            Kind::Panner(s) => s.run(&first(&mut inputs), v, p.ears, rate),
            Kind::Splitter => {
                let b = first(&mut inputs);
                for (i, o) in self.outputs.iter_mut().enumerate() {
                    *o = match b.0.get(i) {
                        Some(c) => Bus(vec![c.clone()]),
                        None if b.is_empty() => Bus::default(),
                        None => Bus::silent(1),
                    };
                }
                return false;
            }
            Kind::Merger => {
                if inputs.iter().all(|b| b.is_empty()) {
                    Bus::default()
                } else {
                    Bus(inputs.iter().map(|b| b.0.first().cloned().unwrap_or_else(zeros)).collect())
                }
            }
            Kind::Analyser(a) => {
                let b = first(&mut inputs);
                a.hear(&b);
                b
            }
            Kind::Script(s) => {
                let b = first(&mut inputs);
                let mut o = Bus::silent(s.playing.len());
                for i in 0..q() {
                    for (c, l) in s.input.iter_mut().enumerate() {
                        l[s.at] = b.0.get(c).map_or(0.0, |b| b[i]);
                    }
                    for (o, p) in o.0.iter_mut().zip(&s.playing) {
                        o[i] = p.get(s.at).copied().unwrap_or(0.0);
                    }
                    s.at += 1;
                    if s.at >= s.size {
                        s.at = 0;
                        s.playing = s.next.take().unwrap_or_else(|| vec![vec![0.0; s.size]; s.playing.len()]);
                        p.news.push(News::Script { node: p.id, input: s.input.clone(), at: now + i as u64 + 1 });
                    }
                }
                o
            }
            Kind::Worklet { channels, alive, failed } => {
                let active = inputs.iter().any(|b| !b.is_empty());
                if *failed || !active && !*alive {
                    self.outputs.iter_mut().for_each(|b| *b = Bus::default());
                    return false;
                }
                let one = self.inputs.len() == 1 && self.outputs.len() == 1 && channels.is_empty();
                for (i, o) in self.outputs.iter_mut().enumerate() {
                    *o = Bus::silent(if one { inputs[0].len().max(1) } else { channels.get(i).copied().unwrap_or(1) });
                }
                match p.host.process(p.id, &inputs, &mut self.outputs, v, now) {
                    Some(a) => *alive = a,
                    None => {
                        *failed = true;
                        self.outputs.iter_mut().for_each(|b| *b = Bus::default());
                    }
                }
                return false;
            }
            Kind::Stream(tap, at) => source::locked(tap).read(at, rate),
            Kind::Record(tap) => {
                source::locked(tap).write(&first(&mut inputs), self.channels, rate);
                return false;
            }
        };
        if let Some(o) = self.outputs.first_mut() {
            *o = out;
        }
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant(g: &mut Graph, v: f32) -> u32 {
        g.add(Kind::Constant(Schedule::from(0.0)), 0, 1, vec![Param::new(1.0, f32::MIN, f32::MAX, true).starting(v)])
    }
    #[test]
    fn adds_up() {
        let mut g = Graph::new(48000.0, 2);
        let (a, b) = (constant(&mut g, 0.25), constant(&mut g, 0.5));
        let gain = g.add(Kind::Gain, 1, 1, vec![Param::new(1.0, f32::MIN, f32::MAX, true).starting(2.0)]);
        g.connect(a, 0, gain, 0, false);
        g.connect(b, 0, gain, 0, false);
        g.connect(gain, 0, DESTINATION, 0, false);
        let o = g.render(&mut Nobody);
        assert_eq!((o.len(), o.0[1][127]), (2, 1.5));
    }
    #[test]
    fn circles() {
        let mut g = Graph::new(1280.0, 1);
        let a = constant(&mut g, 1.0);
        let d = g.add(Kind::Delay(Delay::new(256.0)), 1, 1, vec![Param::new(0.0, 0.0, 1.0, true)]);
        let gain = g.add(Kind::Gain, 1, 1, vec![Param::new(1.0, f32::MIN, f32::MAX, true)]);
        g.connect(a, 0, gain, 0, false);
        g.connect(gain, 0, d, 0, false);
        g.connect(d, 0, gain, 0, false);
        g.connect(gain, 0, DESTINATION, 0, false);
        let v: Vec<f32> = (0..3).map(|_| g.render(&mut Nobody).0[0][5]).collect();
        assert_eq!(v, [1.0, 2.0, 3.0]);
        // Without the delay there is nothing to be heard.
        g.disconnect(gain, 0, d, 0, false);
        g.disconnect(d, 0, gain, 0, false);
        g.connect(gain, 0, gain, 0, false);
        assert_eq!(g.render(&mut Nobody).0[0][5], 0.0);
    }
}
