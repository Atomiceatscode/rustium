//! What the classes of WebRTC (`boot/calls.js`) need: connections with their
//! transports (`rustium_rtc`), and codecs between those and the feeds and taps
//! of tracks. Sound and pictures never wait for the page's scripts.

use super::*;
use rustium_audio::Tap;
use rustium_media::codecs::{Job, Made, Order, PicturePlan, SoundPlan, Work};
use rustium_media::{Codec, Planes, Shape, Track};
use rustium_paint::Bitmap;
use rustium_rtc::rtp::Format;
use rustium_rtc::streams::{Coming, Frame, Got, Plan};
use rustium_rtc::{certificate, Certificate, Channel, Do, Ear, Line, News, Peer, Server, Stats, Told};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Shared<T> = Arc<Mutex<T>>;
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The connections of a page, by number.
#[derive(Default)]
pub(crate) struct Calls(HashMap<u32, Call>);

impl Calls {
    /// Whether something was heard or done lately.
    pub(crate) fn is_busy(&self) -> bool {
        self.0.values().any(|c| locked(&c.last).elapsed() < Duration::from_secs(5))
    }
}

enum Heard {
    News(News),
    /// A frame before it is sent, or before it is decoded, that a script wants
    /// to see.
    Out(u32, Box<Frame>),
}
struct Call {
    peer: Peer,
    news: Shared<VecDeque<(u32, Heard)>>,
    tell: Arc<dyn Fn(u32, Heard) + Send + Sync>,
    /// What is sent, by stream, and who gets what comes in, by ear.
    sends: HashMap<u32, Sending>,
    sinks: Shared<HashMap<u32, Sink>>,
    /// The ears that the page is about to tell of.
    ears: Vec<Ear>,
    names: Vec<(u32, u8, String, u32)>,
    began: Instant,
    last: Shared<Instant>,
    wake: Arc<dyn Fn()>,
}

struct Sending {
    transport: u32,
    offset: u32,
    work: Option<Work>,
    job: (u32, u32, u32, String, u8),
    since: Instant,
    /// How many pictures the codec has not begun with.
    waits: Arc<AtomicU32>,
    key: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
    /// Set while the track is to be heard, and once it is over.
    open: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
    made: Shared<Encoded>,
}
#[derive(Default, Clone, Copy)]
struct Encoded {
    frames: u32,
    time: f64,
    energy: f64,
    level: f64,
    duration: f64,
}
impl Drop for Sending {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

/// Where a stream that comes in goes.
struct Sink {
    to: To,
    held: bool,
    names: HashMap<u8, (String, u32)>,
    work: Option<(u8, Work)>,
    /// Who was heard last: a source or a contributor, when (in milliseconds
    /// since 1970), how loud, and by which time of theirs.
    sources: Vec<(bool, u32, f64, Option<u8>, u32)>,
    got: Shared<Decoded>,
}
#[derive(Clone)]
enum To {
    Nobody,
    Feed(Shared<Option<Bitmap>>, Arc<dyn Fn() + Send + Sync>),
    Tap(Shared<Tap>),
}
#[derive(Default, Clone, Copy)]
struct Decoded {
    frames: u32,
    size: (u32, u32),
    samples: u64,
    energy: f64,
    level: f64,
    duration: f64,
    keys: u32,
    /// The time of the last picture, as its sender counts.
    time: u32,
}

fn loudness(s: &[f32]) -> f64 {
    if s.is_empty() { 0.0 } else { (s.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt() }
}
fn epoch() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0
}

impl Sink {
    fn note(&mut self, g: &Got) {
        let now = epoch();
        for (other, id) in std::iter::once((false, g.ssrc)).chain(g.csrcs.iter().map(|c| (true, *c))) {
            self.sources.retain(|s| (s.0, s.1) != (other, id) && now - s.2 < 10_000.0);
            self.sources.insert(0, (other, id, now, g.level.map(|l| l & 0x7f), g.time));
        }
    }
    /// Has a frame decoded, for the element or whoever uses the track.
    fn decode(&mut self, kind: u8, data: Vec<u8>, time: u32, key: bool, size: (u32, u32)) {
        let Some((name, channels)) = self.names.get(&kind).cloned() else { return };
        if self.work.as_ref().is_none_or(|w| w.0 != kind) {
            let (codec, config) = match name.as_str() {
                "VP8" => (Codec::Vp8, vec![]),
                "VP9" => (Codec::Vp9, vec![]),
                "H264" => (Codec::H264, vec![]),
                "AV1" => (Codec::Av1, vec![]),
                "OPUS" => (Codec::Opus, vec![0, 2, 0, 0, 0, 0, 0xbb, 0x80, 0, 0, 0]),
                "PCMU" => (Codec::Pcm(16, false), vec![1]),
                "PCMA" => (Codec::Pcm(16, false), vec![2]),
                _ => return,
            };
            let shape = match codec {
                Codec::Opus => Shape::Audio { rate: 48000, channels: 2 },
                Codec::Pcm(..) => Shape::Audio { rate: 8000, channels: channels.max(1) as u16 },
                _ => Shape::Video { width: size.0, height: size.1 },
            };
            let (to, got) = (self.to.clone(), self.got.clone());
            let work = Work::new(move |made| {
                for m in made {
                    match (m, &to) {
                        (Made::Picture { raw, time, .. }, to) => {
                            let mut g = locked(&got);
                            (g.frames, g.size, g.time) = (g.frames + 1, (raw.size.0 as u32, raw.size.1 as u32), time as u32);
                            drop(g);
                            let To::Feed(slot, tell) = to else { continue };
                            // Its colours are those that went in.
                            let codes = rustium_media::raw::Codes { primaries: 1, ..raw.codes };
                            let raw = rustium_media::raw::Raw { codes, ..raw };
                            let Some(pixels) = raw.rgba((0, 0, raw.size.0, raw.size.1)) else { continue };
                            let b = Bitmap::from_rgba(raw.size.0 as u32, raw.size.1 as u32, pixels.as_flattened());
                            if locked(slot).replace(b).is_none() {
                                tell();
                            }
                        }
                        (Made::Sound { samples, rate, channels, .. }, to) => {
                            let n = samples.len() / channels.max(1) as usize;
                            let (l, secs) = (loudness(&samples), n as f64 / rate.max(1) as f64);
                            let mut g = locked(&got);
                            (g.samples, g.level, g.energy, g.duration) = (g.samples + n as u64, l, g.energy + l * l * secs, g.duration + secs);
                            drop(g);
                            if let To::Tap(t) = to {
                                locked(t).pour(&samples, channels as usize, rate as f64);
                            }
                        }
                        _ => {}
                    }
                }
            });
            let Some(work) = work else { return };
            work.order(Order::Job(Job::Decode { track: Track { id: 1, codec, shape, config, turn: 0, aspect: 1.0 }, quick: true }));
            self.work = Some((kind, work));
        }
        locked(&self.got).keys += key as u32;
        if let Some((_, w)) = &self.work {
            w.order(Order::Data { data, time: time as i64, duration: None, key });
        }
    }
}

impl Sending {
    /// What the codec makes goes to the peer, or to the script that changes it.
    fn worker(&self, ssrc: u32, line: Line, tell: Arc<dyn Fn(u32, Heard) + Send + Sync>, clock: u32, sound: bool, size: (u32, u32), level: Arc<AtomicU32>) -> Option<Work> {
        let (waits, held, transport, offset, key, made) = (self.waits.clone(), self.held.clone(), self.transport, self.offset, self.key.clone(), self.made.clone());
        Work::new(move |all| {
            for m in all {
                match m {
                    Made::Taken if !sound => drop(waits.fetch_sub(1, Ordering::Relaxed)),
                    Made::Piece { data, time, key, .. } => {
                        let time = offset.wrapping_add((time as f64 * clock as f64 / 1e6).round() as i64 as u32);
                        let level = sound.then(|| level.load(Ordering::Relaxed) as u8);
                        let f = Box::new(Frame { data, time, key: key || sound, width: size.0 as u16, height: size.1 as u16, marker: false, level });
                        locked(&made).frames += 1;
                        if held.load(Ordering::Relaxed) {
                            tell(transport, Heard::Out(ssrc, f));
                        } else {
                            line.tell(transport, Do::Frame(ssrc, f));
                        }
                    }
                    Made::Failed(_) => key.store(true, Ordering::Relaxed),
                    _ => {}
                }
            }
        })
    }
}

/// Fetches what a tap hears, has it encoded and sends it on.
struct Speech {
    tap: Shared<Tap>,
    open: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
    made: Shared<Encoded>,
    level: Arc<AtomicU32>,
}
impl Speech {
    fn run(self, (rate, channels): (u32, usize), mut put: impl FnMut(Vec<f32>)) {
        let _system = rustium_media::enter();
        let mut at = locked(&self.tap).end() as f64;
        while !self.gone.load(Ordering::Relaxed) {
            let mut l = locked(&self.tap).pull(&mut at, channels, rate as f64);
            if !l.is_empty() {
                if !self.open.load(Ordering::Relaxed) {
                    l.fill(0.0);
                }
                let loud = loudness(&l);
                let below = if loud > 0.0 { (-20.0 * loud.log10()).clamp(0.0, 127.0) as u32 } else { 127 };
                self.level.store(below | if loud > 0.005 { 0x80 } else { 0 }, Ordering::Relaxed);
                let secs = l.len() as f64 / channels as f64 / rate as f64;
                let mut m = locked(&self.made);
                (m.level, m.energy, m.duration) = (loud, m.energy + loud * loud * secs, m.duration + secs);
                drop(m);
                put(l);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
/// A sample as telephones have it (G.711).
fn squeezed(x: f32, a_law: bool) -> u8 {
    let v = (x.clamp(-1.0, 1.0) * 32767.0) as i32;
    if a_law {
        let sign = if v >= 0 { 0x80 } else { 0 };
        let m = (if v < 0 { -v - 1 } else { v } >> 3).min(0xfff);
        let e = (32 - (m >> 5).leading_zeros()).min(7);
        let low = if e == 0 { m >> 1 } else { m >> e };
        return (sign | (e << 4) as i32 | low & 0xf) as u8 ^ 0x55;
    }
    let sign = if v < 0 { 0x80 } else { 0 };
    let m = v.abs().min(32635) + 132;
    let e = 24 - (m as u32).leading_zeros();
    !(sign | (e << 4) as i32 | m >> (e + 3) & 0xf) as u8
}

fn list(vm: &mut Vm, args: &[Value], i: usize) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for v in vm.iter_collect(arg(args, i))? {
        out.push(vm.to_text(v)?.to_string());
    }
    Ok(out)
}
fn pairs(l: Vec<String>) -> Vec<(String, String)> {
    let mut i = l.into_iter();
    std::iter::from_fn(|| Some((i.next()?, i.next()?))).collect()
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("rtcNew", 0, |vm, _, _| {
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let news: Shared<VecDeque<(u32, Heard)>> = Arc::default();
            let sinks: Shared<HashMap<u32, Sink>> = Arc::default();
            let last: Shared<Instant> = Arc::new(Mutex::new(Instant::now()));
            let at = last.clone();
            let (own, wake) = (news.clone(), Mutex::new(capture::teller(core(vm), id)));
            let again = capture::teller(core(vm), id);
            let tell: Arc<dyn Fn(u32, Heard) + Send + Sync> = Arc::new(move |t, h| {
                *locked(&at) = Instant::now();
                let mut l = locked(&own);
                // Told only the first time, as it waits to be fetched.
                let first = l.is_empty();
                l.push_back((t, h));
                drop(l);
                if first {
                    (locked(&wake))();
                }
            });
            let (on, into) = (tell.clone(), sinks.clone());
            let peer = Peer::new(Arc::new(move |t, n| {
                if let News::Frame(ear, g) = n {
                    let mut all = locked(&into);
                    let Some(s) = all.get_mut(&ear) else { return };
                    s.note(&g);
                    if !s.held {
                        return s.decode(g.kind, g.data, g.time, g.key, (g.width as u32, g.height as u32));
                    }
                    drop(all);
                    return on(t, Heard::News(News::Frame(ear, g)));
                }
                on(t, Heard::News(n));
            }));
            let call = Call { peer, news, tell, sends: HashMap::default(), sinks, ears: Vec::new(), names: Vec::new(), began: Instant::now(), last, wake: Arc::new(again) };
            core(vm).calls.0.insert(id, call);
            Ok(Value::Num(id as f64))
        }),
        M::Fn("rtcEnd", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            core(vm).calls.0.remove(&id);
            Ok(Value::Undefined)
        }),
        // Makes a certificate that is good until a time in seconds: itself,
        // its key and its fingerprint.
        M::Fn("rtcCertificate", 1, |vm, _, args| {
            let end = number(vm, args, 0)? as i64;
            let Some(c) = certificate::make((epoch() / 1000.0) as i64, end) else { return Ok(Value::Null) };
            let print = certificate::fingerprint("sha-256", &c.certificate).unwrap_or_default();
            let l = vec![Value::Obj(vm.new_buffer(c.certificate)), Value::Obj(vm.new_buffer(c.private_key)), string(vm, print.as_str())?];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        M::Fn("rtcPrint", 1, |vm, _, args| {
            let print = certificate::fingerprint("sha-256", &vm.view_bytes(arg(args, 0)).unwrap_or_default()).unwrap_or_default();
            string(vm, print.as_str())
        }),
        // `rtcDo(connection, transport, what, …)`.
        M::Fn("rtcDo", 3, act),
        M::Fn("rtcTake", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let Some(c) = core(vm).calls.0.get(&id) else { return Ok(Value::Null) };
            let mut news = locked(&c.news);
            let first = news.pop_front();
            // Each is a task of its own.
            if !news.is_empty() {
                (c.wake)();
            }
            drop(news);
            let Some((t, h)) = first else { return Ok(Value::Null) };
            let mut l = vec![Value::Num(t as f64)];
            tell_one(vm, h, &mut l)?;
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // Who was heard last by an ear, five values for each. The third says
        // how long ago.
        M::Fn("rtcSources", 2, |vm, _, args| {
            let (id, ear) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            let Some(c) = core(vm).calls.0.get(&id) else { return Ok(Value::Null) };
            let l = locked(&c.sinks).get(&ear).map(|s| s.sources.clone()).unwrap_or_default();
            let flat = l.into_iter().flat_map(|(other, id, at, level, time)| [other as u8 as f64, id as f64, (epoch() - at).max(0.0), level.map_or(-1.0, |l| l as f64), time as f64]);
            let flat = flat.map(Value::Num).collect();
            Ok(Value::Obj(vm.new_array(flat)))
        }),
        // What the codecs of a stream that is sent, or of an ear, have done.
        M::Fn("rtcCodec", 3, |vm, _, args| {
            let (id, which) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 2))?);
            let out = vm.truthy(arg(args, 1));
            let Some(c) = core(vm).calls.0.get(&id) else { return Ok(Value::Null) };
            let l = if out {
                let m = c.sends.get(&which).map(|s| *locked(&s.made)).unwrap_or_default();
                vec![m.frames as f64, m.level, m.energy, m.duration, m.time]
            } else {
                let g = locked(&c.sinks).get(&which).map(|s| *locked(&s.got)).unwrap_or_default();
                vec![g.frames as f64, g.level, g.energy, g.duration, g.size.0 as f64, g.size.1 as f64, g.samples as f64, g.keys as f64, g.time as f64]
            };
            Ok(Value::Obj(vm.new_array(l.into_iter().map(Value::Num).collect())))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

fn act(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (id, t) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
    let what = text(vm, args, 2)?;
    let args = args.get(3..).unwrap_or(&[]);
    if !core(vm).calls.0.contains_key(&id) {
        return Ok(Value::Undefined);
    }
    let long = |vm: &mut Vm, i: usize| vm.to_uint32(arg(args, i));
    // Those that are nothing or negative count as missing.
    let maybe = |vm: &mut Vm, i: usize| -> Res<Option<f64>> { Ok(if matches!(arg(args, i), Value::Null | Value::Undefined) { None } else { Some(number(vm, args, i)?).filter(|n| *n >= 0.0) }) };
    let flag = |vm: &mut Vm, i: usize| vm.truthy(arg(args, i));
    let does = match what.as_str() {
        "gather" => {
            let l = list(vm, args, 4)?;
            let servers = l.chunks_exact(5).map(|s| {
                let account = s[0].starts_with("turn").then(|| (s[3].clone(), s[4].clone()));
                Server { url: s[0].clone(), host: s[1].clone(), port: s[2].parse().unwrap_or(3478), account }
            });
            Do::Gather { ufrag: text(vm, args, 0)?.to_string(), password: text(vm, args, 1)?.to_string(), servers: servers.collect(), relay_only: flag(vm, 2), hide: flag(vm, 3) }
        }
        "remote" => Do::Remote { ufrag: text(vm, args, 0)?.to_string(), password: text(vm, args, 1)?.to_string(), lite: flag(vm, 2) },
        "candidate" => Do::Candidate(text(vm, args, 0)?.to_string()),
        "over" => Do::NoMoreCandidates,
        "role" => Do::Role(flag(vm, 0)),
        "dtls" => {
            let certificate = Certificate { certificate: vm.view_bytes(arg(args, 1)).unwrap_or_default(), private_key: vm.view_bytes(arg(args, 2)).unwrap_or_default() };
            Do::Dtls { client: flag(vm, 0), certificate, prints: pairs(list(vm, args, 3)?) }
        }
        "sctp" => Do::Sctp { ports: (long(vm, 0)? as u16, long(vm, 1)? as u16), max: long(vm, 2)? },
        "open" => {
            let c = Channel {
                label: text(vm, args, 1)?.to_string(),
                protocol: text(vm, args, 2)?.to_string(),
                unordered: flag(vm, 3),
                max_life: maybe(vm, 4)?.map(|n| n as u16),
                max_again: maybe(vm, 5)?.map(|n| n as u16),
                negotiated: flag(vm, 6),
                priority: long(vm, 7)? as u16,
            };
            Do::Open(long(vm, 0)? as u16, c)
        }
        "say" => {
            let is_text = flag(vm, 1);
            let data = if is_text { text(vm, args, 2)?.to_string().into_bytes() } else { vm.view_bytes(arg(args, 2)).unwrap_or_default() };
            Do::Say(long(vm, 0)? as u16, is_text, data)
        }
        "shut" => Do::Shut(long(vm, 0)? as u16),
        "stop" => Do::Stop,
        "stats" => Do::Stats(long(vm, 0)? as u64),
        "wantkey" => Do::WantKey(long(vm, 0)?),
        // `send(ssrc, type, name, clock, again's ssrc, again's type, name,
        // number of the loudness, extensions…)`.
        "send" => {
            let (ssrc, name) = (long(vm, 0)?, text(vm, args, 2)?);
            let again = maybe(vm, 4)?.map(|s| s as u32);
            let extras = pairs(list(vm, args, 8)?).into_iter().filter_map(|(n, v)| Some((n.parse().ok()?, v.into_bytes()))).collect();
            let plan = Plan {
                ssrc,
                kind: long(vm, 1)? as u8,
                format: format(&name),
                clock: long(vm, 3)?,
                again: again.zip(maybe(vm, 5)?.map(|k| k as u8)),
                extras,
                name: text(vm, args, 6)?.to_string(),
                level: long(vm, 7)? as u8,
            };
            let mut r = [0; 4];
            let _ = aws_lc_rs::rand::fill(&mut r);
            let call = core(vm).calls.0.get_mut(&id).expect("looked up above");
            call.sends.entry(ssrc).or_insert_with(|| Sending {
                transport: t,
                offset: u32::from_be_bytes(r) >> 1,
                work: None,
                job: Default::default(),
                since: Instant::now(),
                waits: Arc::default(),
                key: Arc::new(AtomicBool::new(true)),
                held: Arc::default(),
                open: Arc::new(AtomicBool::new(true)),
                gone: Arc::default(),
                made: Arc::default(),
            });
            Do::Stream(Box::new(plan))
        }
        "unsend" => {
            let ssrc = long(vm, 0)?;
            core(vm).calls.0.get_mut(&id).expect("looked up above").sends.remove(&ssrc);
            Do::EndStream(ssrc)
        }
        "sound" => return sound(vm, id, args),
        "picture" => return picture(vm, id, args),
        // Streams and ears whose frames scripts want to see first.
        "hold" => {
            let (which, out, on) = (long(vm, 0)?, flag(vm, 1), flag(vm, 2));
            let call = core(vm).calls.0.get_mut(&id).expect("looked up above");
            if out {
                let _ = call.sends.get(&which).map(|s| s.held.store(on, Ordering::Relaxed));
            } else {
                let _ = locked(&call.sinks).get_mut(&which).map(|s| s.held = on);
            }
            return Ok(Value::Undefined);
        }
        "gate" => {
            let (ssrc, on) = (long(vm, 0)?, flag(vm, 1));
            let _ = core(vm).calls.0[&id].sends.get(&ssrc).map(|s| s.open.store(on, Ordering::Relaxed));
            return Ok(Value::Undefined);
        }
        "key" => {
            let ssrc = long(vm, 0)?;
            let _ = core(vm).calls.0[&id].sends.get(&ssrc).map(|s| s.key.store(true, Ordering::Relaxed));
            return Ok(Value::Undefined);
        }
        // Frames that a script has changed: `(ssrc, bytes, time, key, width,
        // height)`, or `(ear, bytes, time, key, width, height, type)`.
        "frame" | "decode" => {
            let (which, data, time) = (long(vm, 0)?, vm.view_bytes(arg(args, 1)).unwrap_or_default(), long(vm, 2)?);
            let (key, w, h) = (flag(vm, 3), long(vm, 4)?, long(vm, 5)?);
            if what.as_str() == "decode" {
                let kind = long(vm, 6)? as u8;
                if let Some(s) = locked(&core(vm).calls.0[&id].sinks).get_mut(&which) {
                    s.decode(kind, data, time, key, (w, h));
                }
                return Ok(Value::Undefined);
            }
            let level = maybe(vm, 6)?.map(|l| l as u8);
            Do::Frame(which, Box::new(Frame { data, time, key, width: w as u16, height: h as u16, marker: false, level }))
        }
        // `ear(number, mid, number of mid, of the loudness, nack)` begins with
        // one, `kind` and `source` say more, and `listen` ends the list.
        "ear" => {
            let e = Ear { id: long(vm, 0)?, mid: text(vm, args, 1)?.to_string(), mid_extra: long(vm, 2)? as u8, level_extra: long(vm, 3)? as u8, nack: flag(vm, 4), ..Ear::default() };
            core(vm).calls.0.get_mut(&id).expect("looked up above").ears.push(e);
            return Ok(Value::Undefined);
        }
        "kind" => {
            let (kind, name, clock, channels, of) = (long(vm, 0)? as u8, text(vm, args, 1)?.to_string(), long(vm, 2)?, long(vm, 3)?, maybe(vm, 4)?);
            let call = core(vm).calls.0.get_mut(&id).expect("looked up above");
            let Some(e) = call.ears.last_mut() else { return Ok(Value::Undefined) };
            match of {
                Some(of) => e.again_kinds.push((kind, of as u8)),
                None => {
                    e.kinds.push((kind, Coming { format: format(&name), clock }));
                    call.names.push((e.id, kind, name, channels));
                }
            }
            return Ok(Value::Undefined);
        }
        "source" => {
            let (ssrc, of) = (long(vm, 0)?, maybe(vm, 1)?);
            let call = core(vm).calls.0.get_mut(&id).expect("looked up above");
            if let Some(e) = call.ears.last_mut() {
                match of {
                    Some(of) => e.again.push((ssrc, of as u32)),
                    None => e.ssrcs.push(ssrc),
                }
            }
            return Ok(Value::Undefined);
        }
        "listen" => {
            let call = core(vm).calls.0.get_mut(&id).expect("looked up above");
            let mut sinks = locked(&call.sinks);
            for e in &call.ears {
                sinks.entry(e.id).or_insert_with(new_sink).names.clear();
            }
            for (ear, kind, name, channels) in call.names.drain(..) {
                if let Some(s) = sinks.get_mut(&ear) {
                    s.names.insert(kind, (name, channels));
                }
            }
            drop(sinks);
            Do::Listen(std::mem::take(&mut call.ears))
        }
        // `sink(ear, tap or -1, feed or -1)`.
        "sink" => {
            let (ear, tap, feed) = (long(vm, 0)?, maybe(vm, 1)?, maybe(vm, 2)?);
            let core = core(vm);
            let to = match (tap.and_then(|t| core.audio.taps.get(t as usize).cloned()), feed) {
                (Some(t), _) => To::Tap(t),
                (_, Some(f)) => {
                    let tell = Mutex::new(capture::teller(core, f as u32));
                    core.capture.slot(f as u32).map_or(To::Nobody, |s| To::Feed(s, Arc::new(move || (locked(&tell))())))
                }
                _ => To::Nobody,
            };
            let mut sinks = locked(&core.calls.0[&id].sinks);
            let s = sinks.entry(ear).or_insert_with(new_sink);
            (s.to, s.work) = (to, None);
            return Ok(Value::Undefined);
        }
        _ => return Ok(Value::Undefined),
    };
    let call = &core(vm).calls.0[&id];
    *locked(&call.last) = Instant::now();
    call.peer.tell(t, does);
    Ok(Value::Undefined)
}
fn new_sink() -> Sink {
    Sink { to: To::Nobody, held: false, names: HashMap::default(), work: None, sources: Vec::new(), got: Arc::default() }
}
fn format(name: &str) -> Format {
    match name {
        "VP8" => Format::Vp8,
        "VP9" => Format::Vp9,
        "H264" => Format::H264,
        "AV1" => Format::Av1,
        _ => Format::Whole,
    }
}

/// `sound(ssrc, tap, codec, bits, channels, frame's length)` sends what a tap
/// hears from now on.
fn sound(vm: &mut Vm, id: u32, args: &[Value]) -> Res {
    let (ssrc, tap) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))? as usize);
    let name = text(vm, args, 2)?;
    let (bits, channels, frame) = (vm.to_uint32(arg(args, 3))?, vm.to_uint32(arg(args, 4))?.clamp(1, 2), vm.to_uint32(arg(args, 5))?);
    let core = core(vm);
    let tap = core.audio.taps.get(tap).cloned();
    let call = core.calls.0.get_mut(&id).expect("looked up above");
    let (line, tell, began) = (call.peer.line(), call.tell.clone(), call.began);
    let Some(s) = call.sends.get_mut(&ssrc) else { return Ok(Value::Undefined) };
    // The one before it ends.
    s.gone.store(true, Ordering::Relaxed);
    s.gone = Arc::default();
    let Some(tap) = tap else { return Ok(Value::Undefined) };
    let level: Arc<AtomicU32> = Arc::default();
    let speech = Speech { tap, open: s.open.clone(), gone: s.gone.clone(), made: s.made.clone(), level: level.clone() };
    let start = began.elapsed().as_micros() as i64;
    if name.as_str() != "OPUS" {
        let a_law = name.as_str() == "PCMA";
        let (transport, offset, made, held) = (s.transport, s.offset.wrapping_add((start / 125) as u32), s.made.clone(), s.held.clone());
        std::thread::spawn(move || {
            let (mut waiting, mut at) = (Vec::new(), 0u32);
            speech.run((8000, 1), |l| {
                waiting.extend(l);
                while waiting.len() >= 160 {
                    let data = waiting.drain(..160).map(|x| squeezed(x, a_law)).collect();
                    let f = Box::new(Frame { data, time: offset.wrapping_add(at), key: true, level: Some(level.load(Ordering::Relaxed) as u8), ..Frame::default() });
                    at = at.wrapping_add(160);
                    locked(&made).frames += 1;
                    if held.load(Ordering::Relaxed) {
                        tell(transport, Heard::Out(ssrc, f));
                    } else {
                        line.tell(transport, Do::Frame(ssrc, f));
                    }
                }
            });
        });
        return Ok(Value::Undefined);
    }
    let Some(work) = s.worker(ssrc, line, tell, 48000, true, (0, 0), level) else { return Ok(Value::Undefined) };
    work.order(Order::Job(Job::Sound(SoundPlan {
        codec: Codec::Opus,
        rate: 48000,
        channels: channels as u16,
        bits: if bits > 0 { bits.clamp(6000, 510_000) } else { 32_000 * channels },
        constant: false,
        frame: if matches!(frame, 10_000 | 20_000 | 40_000 | 60_000) { frame } else { 20_000 },
        complexity: 5,
        purpose: 0,
        signal: 0,
        quiet: false,
        repeats: true,
        loss: 5,
    })));
    std::thread::spawn(move || {
        let mut count = 0i64;
        speech.run((48000, channels as usize), |samples| {
            let n = (samples.len() / channels as usize) as i64;
            work.order(Order::Samples { samples, rate: 48000, channels: channels as u16, time: start + count * 1_000_000 / 48000 });
            count += n;
        });
    });
    Ok(Value::Undefined)
}

/// `picture(ssrc, feed, black, codec, width, height, bits, rate, layers)` sends what a
/// feed shows now. Returns whether it did.
fn picture(vm: &mut Vm, id: u32, args: &[Value]) -> Res {
    let (ssrc, feed, black) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?, vm.truthy(arg(args, 2)));
    let name = text(vm, args, 3)?.to_string();
    let size = (vm.to_uint32(arg(args, 4))?.clamp(2, 4096) & !1, vm.to_uint32(arg(args, 5))?.clamp(2, 4096) & !1);
    let (bits, rate) = (vm.to_uint32(arg(args, 6))?.max(30_000), number(vm, args, 7)?);
    let layers = vm.to_uint32(arg(args, 8))?.clamp(1, 3) as u8;
    let core = core(vm);
    let Some(b) = core.capture.shown(feed) else { return Ok(Value::Bool(false)) };
    let call = core.calls.0.get_mut(&id).expect("looked up above");
    let (line, tell, began) = (call.peer.line(), call.tell.clone(), call.began);
    let Some(s) = call.sends.get_mut(&ssrc) else { return Ok(Value::Bool(false)) };
    if s.waits.load(Ordering::Relaxed) >= 2 {
        // The codec does not keep up, so this one is left out.
        return Ok(Value::Bool(false));
    }
    let far = (bits as f64 / s.job.2.max(1) as f64 - 1.0).abs() > 0.4 && s.since.elapsed() > Duration::from_secs(4);
    if s.work.is_none() || (s.job.0, s.job.1) != size || s.job.3 != name || s.job.4 != layers || far {
        let codec = match name.as_str() {
            "VP8" => Codec::Vp8,
            "H264" => Codec::H264,
            "AV1" => Codec::Av1,
            _ => return Ok(Value::Bool(false)),
        };
        s.waits = Arc::default();
        let Some(work) = s.worker(ssrc, line, tell, 90000, false, size, Arc::default()) else { return Ok(Value::Bool(false)) };
        let rate = if rate > 0.0 { rate.min(60.0) } else { 30.0 };
        work.order(Order::Job(Job::Pictures(PicturePlan { codec, size, bits, rate, constant: false, realtime: true, layers, start_codes: true, profile: if codec == Codec::H264 { 0x42 } else { 0 } })));
        (s.work, s.job, s.since) = (Some(work), (size.0, size.1, bits, name, layers), Instant::now());
        s.key.store(true, Ordering::Relaxed);
    }
    let weights = rustium_media::raw::Weights::Bt601;
    let planes = if black {
        let n = (size.0 * size.1) as usize;
        Planes { size, y: vec![16; n], u: vec![128; n / 4], v: vec![128; n / 4], srgb: false }
    } else {
        Planes::new(&b, size, weights.of())
    };
    s.waits.fetch_add(1, Ordering::Relaxed);
    let key = s.key.swap(false, Ordering::Relaxed);
    if let Some(w) = &s.work {
        w.order(Order::Picture { planes, weights, time: began.elapsed().as_micros() as i64, duration: None, key });
    }
    Ok(Value::Bool(true))
}

/// Puts what a thread has told into the form that the boot code reads: what it
/// is, and then more about it.
fn tell_one(vm: &mut Vm, h: Heard, l: &mut Vec<Value>) -> Res<()> {
    let n = |v: f64| Value::Num(v);
    macro_rules! say {
        ($($v:expr),*) => {{ $( let v = $v; vm.keep(v); l.push(v); )* }};
    }
    match h {
        Heard::Out(ssrc, f) => {
            say!(string(vm, "out")?, n(ssrc as f64), Value::Obj(vm.new_buffer(f.data)), n(f.time as f64), Value::Bool(f.key), n(f.width as f64), n(f.height as f64), n(f.level.map_or(-1.0, |l| l as f64)));
        }
        Heard::News(News::Frame(ear, g)) => {
            say!(string(vm, "in")?, n(ear as f64), Value::Obj(vm.new_buffer(g.data)), n(g.time as f64), Value::Bool(g.key), n(g.width as f64), n(g.height as f64), n(g.kind as f64), n(g.ssrc as f64), n(g.seq as f64), n(g.level.map_or(-1.0, |l| l as f64)));
            for c in g.csrcs {
                say!(n(c as f64));
            }
        }
        Heard::News(News::Candidate(line, url)) => {
            say!(string(vm, "candidate")?, string(vm, line.as_str())?);
            if let Some(u) = url {
                say!(string(vm, u.as_str())?);
            }
        }
        Heard::News(News::Gathered) => say!(string(vm, "gathered")?),
        Heard::News(News::Ice(s)) => say!(string(vm, "ice")?, string(vm, s.name())?),
        Heard::News(News::Selected(a, b)) => say!(string(vm, "selected")?, string(vm, a.as_str())?, string(vm, b.as_str())?),
        Heard::News(News::ServerError(url, code, why)) => say!(string(vm, "error")?, string(vm, url.as_str())?, n(code as f64), string(vm, why.as_str())?),
        Heard::News(News::Role(r)) => say!(string(vm, "role")?, Value::Bool(r)),
        Heard::News(News::Dtls(s)) => say!(string(vm, "dtls")?, string(vm, s)?),
        Heard::News(News::Certificate(c)) => say!(string(vm, "certificate")?, Value::Obj(vm.new_buffer(c))),
        Heard::News(News::Heard(ear, ssrc)) => say!(string(vm, "heard")?, n(ear as f64), n(ssrc as f64)),
        Heard::News(News::KeyWanted(ssrc)) => {
            say!(string(vm, "key")?, n(ssrc as f64));
            for c in core(vm).calls.0.values() {
                let _ = c.sends.get(&ssrc).map(|s| s.key.store(true, Ordering::Relaxed));
            }
        }
        Heard::News(News::Rate(r)) => say!(string(vm, "rate")?, n(r as f64)),
        Heard::News(News::Bye(ear)) => say!(string(vm, "bye")?, n(ear as f64)),
        Heard::News(News::Data(t)) => match t {
            Told::Open => say!(string(vm, "sctp")?, Value::Bool(true)),
            Told::Lost(e) => say!(string(vm, "sctp")?, Value::Bool(false), Value::Bool(e)),
            Told::Channel(id, c) => {
                let some = |v: Option<u16>| v.map_or(Value::Null, |v| Value::Num(v as f64));
                say!(string(vm, "channel")?, n(id as f64), string(vm, c.label.as_str())?, string(vm, c.protocol.as_str())?, Value::Bool(c.unordered), some(c.max_life), some(c.max_again), n(c.priority as f64));
            }
            Told::ChannelOpen(id) => say!(string(vm, "open")?, n(id as f64)),
            Told::Message(id, is_text, data) => {
                let d = if is_text { string(vm, String::from_utf8_lossy(&data).as_ref())? } else { Value::Obj(vm.new_buffer(data)) };
                say!(string(vm, "message")?, n(id as f64), d);
            }
            Told::Waiting(id, bytes) => say!(string(vm, "waiting")?, n(id as f64), n(bytes as f64)),
            Told::Closed(id) => say!(string(vm, "closed")?, n(id as f64)),
        },
        Heard::News(News::Stats(ask, s)) => {
            say!(string(vm, "stats")?, n(ask as f64));
            told_stats(vm, &s, l)?;
        }
    }
    Ok(())
}
/// The numbers of the transport, then a list for each stream that is sent and
/// each that comes in.
fn told_stats(vm: &mut Vm, s: &Stats, l: &mut Vec<Value>) -> Res<()> {
    let of = |vm: &mut Vm, l: Vec<f64>| Value::Obj(vm.new_array(l.into_iter().map(Value::Num).collect()));
    let i = &s.ice;
    let all = vec![
        s.packets_sent as f64, s.packets_received as f64, s.bytes_sent as f64, s.bytes_received as f64, i.sent as f64, i.received as f64, i.answers_sent as f64, i.answers_received as f64,
        i.round_trip, i.all_round_trips, s.controlling as u8 as f64, s.rate as f64, s.changes as f64, s.version.unwrap_or(0) as f64,
    ];
    let v = of(vm, all);
    vm.keep(v);
    l.push(v);
    let p = string(vm, s.profile.unwrap_or(""))?;
    vm.keep(p);
    l.push(p);
    for (ssrc, o) in &s.out {
        let b = o.block.unwrap_or_default();
        let v = vec![
            0.0, *ssrc as f64, o.packets as f64, o.bytes as f64, o.heads as f64, o.frames as f64, o.keys as f64, o.again_packets as f64, o.again_bytes as f64, o.nacks as f64, o.plis as f64,
            o.width as f64, o.height as f64, o.block.is_some() as u8 as f64, b.fraction as f64 / 256.0, b.lost as f64, b.jitter as f64, o.trip.unwrap_or(-1.0), o.all_trips, o.trips as f64, o.reports as f64,
        ];
        let v = of(vm, v);
        vm.keep(v);
        l.push(v);
    }
    for (ear, ssrc, r) in &s.back {
        let q = r.report;
        let v = vec![
            1.0, *ssrc as f64, *ear as f64, r.packets as f64, r.bytes as f64, r.heads as f64, r.lost as f64, r.jitter, r.frames as f64, r.keys as f64, r.nacks as f64, r.plis as f64, r.again_packets as f64,
            r.again_bytes as f64, r.discarded as f64, r.last, r.reports as f64, q.map_or(0.0, |q| (q.0 as f64 / 4294967296.0 - 2_208_988_800.0) * 1000.0), q.map_or(0.0, |q| q.1 as f64), q.map_or(0.0, |q| q.2 as f64),
        ];
        let v = of(vm, v);
        vm.keep(v);
        l.push(v);
    }
    Ok(())
}
