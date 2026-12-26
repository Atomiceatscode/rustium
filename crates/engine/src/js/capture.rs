//! Pictures and sound on their way: from canvases, elements and devices to
//! elements and recordings. The classes are in the boot code (`8-capture.js`),
//! which knows sources of pictures (feeds) and of sound (taps) by numbers.

use super::*;
use crate::fetcher::{Kind as Load, Payload, Reply};
use rustium_audio::Tap;
use rustium_media::{Camera, Codec, Container, Microphone, News, Plan, Recorder, Speaker};
use rustium_paint::Bitmap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Shared<T> = Arc<Mutex<T>>;
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the thread of a device counts.
#[derive(Default)]
struct Counts {
    /// Pictures or frames of sound so far.
    all: AtomicU64,
    /// Pictures left out since fewer are wanted than the device gives.
    skipped: AtomicU64,
    /// How many are wanted in a second, as the bits of an `f64`; all if zero.
    wanted: AtomicU64,
}

/// Where pictures come from.
#[derive(Default)]
struct Feed {
    counts: Arc<Counts>,
    picture: Option<Rc<Bitmap>>,
    clean: bool,
    /// The same for other threads.
    copy: Option<Arc<Bitmap>>,
    /// What a camera has seen last.
    slot: Option<Shared<Option<Bitmap>>>,
    /// Set once nobody wants it any more.
    gone: Arc<AtomicBool>,
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

/// What a page has of these.
#[derive(Default)]
pub(crate) struct Capture {
    feeds: HashMap<u32, Feed>,
    ears: HashMap<u32, Shared<Hearing>>,
    records: HashMap<u32, Record>,
    /// Microphones in use, by their taps.
    microphones: HashMap<u32, Arc<AtomicBool>>,
}
impl Capture {
    /// Where another thread puts pictures for a feed.
    pub(super) fn slot(&mut self, id: u32) -> Option<Shared<Option<Bitmap>>> {
        Some(self.feeds.get_mut(&id)?.slot.get_or_insert_with(Arc::default).clone())
    }
    pub(super) fn shown(&self, id: u32) -> Option<Rc<Bitmap>> {
        self.feeds.get(&id)?.picture.clone()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.ears.values().for_each(|h| locked(h).gone = true);
        self.microphones.values().for_each(|g| g.store(true, Ordering::Relaxed));
    }
}

struct Record {
    recorder: Recorder,
    /// Which of the tracks are to be heard.
    gates: Vec<Arc<AtomicBool>>,
    news: Shared<Told>,
}
#[derive(Default)]
struct Told {
    bytes: Vec<u8>,
    flushed: Vec<f64>,
    /// 1 once all is over, 2 if it went wrong.
    end: u8,
}

/// Sound that an element plays.
struct Hearing {
    taps: Vec<(Shared<Tap>, f64)>,
    volume: f32,
    gone: bool,
}
/// Plays what comes until it is told to stop.
fn hear(h: &Shared<Hearing>) {
    let _system = rustium_media::enter();
    let Some(mut speaker) = Speaker::open(48000, 2) else { return };
    let mut ready: VecDeque<f32> = VecDeque::new();
    loop {
        let volume = {
            let mut h = locked(h);
            if h.gone {
                return;
            }
            let mut parts = Vec::new();
            for (t, at) in &mut h.taps {
                parts.push(locked(t).pull(at, 2, 48000.0));
            }
            let n = parts.iter().map(Vec::len).max().unwrap_or(0);
            ready.extend((0..n).map(|i| parts.iter().map(|p| p.get(i).copied().unwrap_or(0.0)).sum::<f32>()));
            h.volume
        };
        // Never far behind.
        if ready.len() > 30_000 {
            let extra = (ready.len() - 10_000) & !1;
            ready.drain(..extra);
        }
        if !ready.is_empty() {
            speaker.play(&mut ready, volume, 1.0, 0.0);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

static FAKE_DEVICES: AtomicBool = AtomicBool::new(false);
static FAKE_CONSENT: AtomicBool = AtomicBool::new(false);
/// Pretends that there are a camera and a microphone, or that the user agrees
/// to everything that pages ask for.
pub fn pretend(devices: bool, consent: bool) {
    FAKE_DEVICES.store(devices, Ordering::Relaxed);
    FAKE_CONSENT.store(consent, Ordering::Relaxed);
}

/// Pixels of pictures that nobody needs any more. Giving them back to the thread
/// that made them keeps the memory of cameras small.
static SPARE: Mutex<Vec<Vec<[u8; 4]>>> = Mutex::new(Vec::new());
fn spare(n: usize) -> Vec<[u8; 4]> {
    let mut l = locked(&SPARE);
    let i = l.iter().position(|v| v.len() == n);
    i.map(|i| l.swap_remove(i)).unwrap_or_default()
}
fn give_back(b: Bitmap) {
    let mut l = locked(&SPARE);
    if l.len() >= 6 {
        l.remove(0);
    }
    l.push(b.pixels);
}

/// What a camera that is not there sees: a disc that fills up on green, and
/// the time as a row of squares.
fn pretended(size: (u32, u32), n: u32) -> Bitmap {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let r = h / 4;
    let turn = (n % 30) as f32 / 30.0;
    let mut pixels = spare((w * h) as usize);
    pixels.clear();
    pixels.resize((w * h) as usize, [0, 168, 0, 255]);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x - w / 2, y - h / 2);
            if dx * dx + dy * dy <= r * r {
                let a = (dx as f32).atan2(-dy as f32) / std::f32::consts::TAU;
                pixels[(y * w + x) as usize] = if a.rem_euclid(1.0) < turn { [255, 230, 0, 255] } else { [40, 40, 40, 255] };
            }
        }
    }
    let side = (w / 40).max(2);
    for i in 0..16 {
        if n >> i & 1 == 1 {
            for y in side..(2 * side).min(h) {
                for x in side * (2 + 2 * i)..(side * (3 + 2 * i)).min(w) {
                    pixels[(y * w + x) as usize] = [255, 255, 255, 255];
                }
            }
        }
    }
    Bitmap { width: size.0, height: size.1, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact: None, wide: None }
}

/// The thread of a camera.
fn watch(id: &str, size: (u32, u32), rate: f64, slot: &Shared<Option<Bitmap>>, gone: &AtomicBool, counts: &Counts, tell: &dyn Fn()) {
    let _system = rustium_media::enter();
    let due = std::cell::Cell::new(1.0);
    let show = |b: Bitmap| {
        counts.all.fetch_add(1, Ordering::Relaxed);
        let wanted = f64::from_bits(counts.wanted.load(Ordering::Relaxed));
        if wanted > 0.0 && wanted < rate {
            due.set(due.get() + wanted / rate);
            if due.get() < 1.0 {
                counts.skipped.fetch_add(1, Ordering::Relaxed);
                return give_back(b);
            }
            due.set(due.get() - 1.0);
        }
        // Nobody has looked at the last one yet.
        let last = locked(slot).replace(b);
        match last {
            Some(b) => give_back(b),
            None => tell(),
        }
    };
    if FAKE_DEVICES.load(Ordering::Relaxed) {
        let (start, mut n) = (Instant::now(), 0u32);
        while !gone.load(Ordering::Relaxed) {
            show(pretended(size, n));
            n += 1;
            let next = Duration::from_secs_f64(n as f64 / rate.clamp(1.0, 60.0));
            std::thread::sleep(next.saturating_sub(start.elapsed()));
        }
        return;
    }
    if id == "screen" {
        let mut next = Instant::now();
        while !gone.load(Ordering::Relaxed) {
            let Some(b) = rustium_media::screen(size) else { break };
            show(b);
            next = (next + Duration::from_secs_f64(1.0 / rate.clamp(1.0, 60.0))).max(Instant::now());
            std::thread::sleep(next - Instant::now());
        }
    } else if let Some(mut c) = Camera::open(id, size, rate) {
        while !gone.load(Ordering::Relaxed) {
            match c.read() {
                Some(b) => drop(b.map(show)),
                None => break,
            }
        }
    }
    // A slot without a camera behind it tells that it is over.
    gone.store(true, Ordering::Relaxed);
    tell();
}
/// The thread of a microphone.
fn listen(id: &str, tap: &Mutex<Tap>, gone: &AtomicBool, counts: &Counts, tell: &dyn Fn()) {
    let _system = rustium_media::enter();
    if FAKE_DEVICES.load(Ordering::Relaxed) {
        // A short beep twice a second.
        let (start, mut n) = (Instant::now(), 0u64);
        while !gone.load(Ordering::Relaxed) {
            let part: Vec<f32> = (n * 480..(n + 1) * 480)
                .flat_map(|i| [if i % 24000 < 4800 { (i as f64 * 440.0 / 48000.0 * std::f64::consts::TAU).sin() as f32 * 0.3 } else { 0.0 }; 2])
                .collect();
            locked(tap).pour(&part, 2, 48000.0);
            counts.all.fetch_add(480, Ordering::Relaxed);
            n += 1;
            std::thread::sleep(Duration::from_millis(n * 10).saturating_sub(start.elapsed()));
        }
        return;
    }
    if let Some(mut m) = Microphone::open(id) {
        while !gone.load(Ordering::Relaxed) {
            match m.read() {
                Some(l) if !l.is_empty() => {
                    counts.all.fetch_add(l.len() as u64 / 2, Ordering::Relaxed);
                    locked(tap).pour(&l, 2, 48000.0);
                }
                Some(_) => {}
                None => break,
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if !gone.swap(true, Ordering::Relaxed) {
        tell();
    }
}

/// Something has come from a camera or a recorder.
pub(crate) fn news(vm: &mut Vm, id: u32) {
    let args = [Value::Num(id as f64)];
    enter(vm);
    if let Err(e) = hosted(vm, "captureNews", &args) {
        report(vm, e);
    }
    checkpoint(vm);
}
/// How another thread says that.
pub(super) fn teller(core: &Core, id: u32) -> impl Fn() + Send + 'static {
    let (deliver, load) = (core.env.fetcher.deliver(), core.load);
    move || deliver(Reply { load, kind: Load::Capture(id), result: Ok(Payload::Nothing) })
}

impl Core {
    /// Gives an element with a number a picture to show.
    fn show_feed(&mut self, id: u32, b: Rc<Bitmap>, clean: bool) {
        let Some(m) = self.media.get_mut(&id) else { return };
        m.show(b.clone(), clean);
        let n = m.node();
        if !m.is_hidden() {
            self.show_video(n, b);
        }
    }
}

fn codec(name: &str) -> Option<Codec> {
    Some(match name {
        "vp8" => Codec::Vp8,
        "h264" => Codec::H264,
        "opus" => Codec::Opus,
        "aac" => Codec::Aac,
        "pcm" => Codec::Pcm(32, true),
        _ => return None,
    })
}
fn strings(vm: &mut Vm, l: Vec<(String, String)>) -> Res {
    let mut out = Vec::new();
    for (a, b) in l {
        out.push(string(vm, a)?);
        out.push(string(vm, b)?);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("feedNew", 0, |vm, _, _| {
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let mut f = Feed::default();
            f.clean = true;
            core(vm).capture.feeds.insert(id, f);
            Ok(Value::Num(id as f64))
        }),
        M::Fn("feedDrop", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            core(vm).capture.feeds.remove(&id);
            Ok(Value::Undefined)
        }),
        // Takes what a canvas, an element or a bitmap shows. Returns the size
        // and whether scripts may look at it, or `null` if there is nothing.
        M::Fn("feedFrom", 2, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let node = as_node(vm, arg(args, 1));
            let shown = node.and_then(|n| core(vm).canvas_shown(n));
            let found = match shown {
                Some(b) => Some(b),
                None => super::canvas::image_source(vm, arg(args, 1), false)?,
            };
            let Some((b, clean)) = found else { return Ok(Value::Null) };
            let size = (b.width, b.height);
            if let Some(f) = core(vm).capture.feeds.get_mut(&id) {
                (f.picture, f.clean, f.copy) = (Some(b), clean, None);
            }
            let l = vec![Value::Num(size.0 as f64), Value::Num(size.1 as f64), Value::Bool(clean)];
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // The last picture of a camera: the same, or `false` if it is gone.
        M::Fn("feedTake", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let Some(f) = core(vm).capture.feeds.get_mut(&id) else { return Ok(Value::Null) };
            let Some(b) = f.slot.as_ref().and_then(|s| locked(s).take()) else {
                return Ok(if f.gone.load(Ordering::Relaxed) { Value::Bool(false) } else { Value::Null });
            };
            let l = vec![Value::Num(b.width as f64), Value::Num(b.height as f64), Value::Bool(true)];
            f.copy = None;
            if let Some(Ok(b)) = f.picture.replace(Rc::new(b)).map(Rc::try_unwrap) {
                give_back(b);
            }
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // `feedShow(element's number, feed, black)`.
        M::Fn("feedShow", 3, |vm, _, args| {
            let (to, id, black) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?, vm.truthy(arg(args, 2)));
            let core = core(vm);
            let Some((b, clean)) = core.capture.feeds.get(&id).and_then(|f| Some((f.picture.clone()?, f.clean))) else { return Ok(Value::Undefined) };
            let b = if black { Rc::new(Bitmap { pixels: vec![[0, 0, 0, 255]; b.pixels.len()], vector: None, exact: None, wide: None, ..*b }) } else { b };
            core.show_feed(to, b, clean);
            Ok(Value::Undefined)
        }),
        // The picture as an `ImageBitmap`.
        M::Fn("feedBitmap", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let f = core(vm).capture.feeds.get(&id).and_then(|f| Some((f.picture.clone()?, f.clean)));
            Ok(f.map_or(Value::Null, |(b, clean)| super::canvas::new_bitmap(vm, (*b).clone(), clean)))
        }),
        // How often a canvas was drawn on.
        M::Fn("canvasCount", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            Ok(Value::Num(core(vm).canvases.get(&n).map_or(0, |s| s.changes()) as f64))
        }),
        // Whether scripts may look at what an element with a number plays.
        M::Fn("mediaClean", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            Ok(Value::Bool(core(vm).media.get(&id).is_none_or(|m| m.clean)))
        }),
        // Has a tap hear what an element with a number plays.
        M::Fn("mediaListen", 2, |vm, _, args| {
            let (id, tap) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))? as usize);
            let core = core(vm);
            if let (Some(m), Some(t)) = (core.media.get(&id), core.audio.taps.get(tap)) {
                m.listen(t.clone());
            }
            Ok(Value::Undefined)
        }),
        // `hear(taps, volume)` has them heard, with a number.
        M::Fn("hear", 2, |vm, _, args| {
            let taps = taps(vm, arg(args, 0))?;
            let volume = number(vm, args, 1)? as f32;
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let h = Arc::new(Mutex::new(Hearing { taps, volume, gone: false }));
            core(vm).capture.ears.insert(id, h.clone());
            if !rustium_media::is_silent() {
                let _ = std::thread::Builder::new().name("hearing".into()).spawn(move || hear(&h));
            }
            Ok(Value::Num(id as f64))
        }),
        M::Fn("hearing", 2, |vm, _, args| {
            let (id, volume) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?);
            if let Some(h) = core(vm).capture.ears.get(&id) {
                locked(h).volume = volume as f32;
            }
            if volume < 0.0 {
                if let Some(h) = core(vm).capture.ears.remove(&id) {
                    locked(&h).gone = true;
                }
            }
            Ok(Value::Undefined)
        }),
        // Whether nobody is there to press buttons.
        M::Fn("pretends", 0, |_, _, _| Ok(Value::Bool(FAKE_CONSENT.load(Ordering::Relaxed)))),
        // What identifies the cameras or microphones and what they are called.
        M::Fn("devices", 1, |vm, _, args| {
            let video = vm.truthy(arg(args, 0));
            let l = if FAKE_DEVICES.load(Ordering::Relaxed) {
                vec![("pretended".into(), if video { "fake_device_0" } else { "Fake Default Audio Input" }.into())]
            } else {
                rustium_media::devices(video)
            };
            strings(vm, l)
        }),
        // `cameraOpen(feed, device, width, height, rate)`.
        M::Fn("cameraOpen", 5, |vm, _, args| {
            let (id, name) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            let (size, rate) = ((vm.to_uint32(arg(args, 2))?.clamp(2, 4096), vm.to_uint32(arg(args, 3))?.clamp(2, 4096)), number(vm, args, 4)?);
            let core = core(vm);
            let tell = teller(core, id);
            if let Some(f) = core.capture.feeds.get_mut(&id) {
                let slot: Shared<Option<Bitmap>> = Arc::default();
                f.slot = Some(slot.clone());
                let (gone, counts) = (f.gone.clone(), f.counts.clone());
                let _ = std::thread::Builder::new().name("camera".into()).spawn(move || watch(&name, size, rate, &slot, &gone, &counts, &tell));
            }
            Ok(Value::Undefined)
        }),
        // How many pictures a camera, or frames a microphone, has given, and how many were left out.
        M::Fn("feedCounts", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let c = core(vm).capture.feeds.get(&id).map(|f| f.counts.clone()).unwrap_or_default();
            let l = [&c.all, &c.skipped].map(|n| Value::Num(n.load(Ordering::Relaxed) as f64)).to_vec();
            Ok(Value::Obj(vm.new_array(l)))
        }),
        // Fewer pictures in a second than the camera gives.
        M::Fn("feedRate", 2, |vm, _, args| {
            let (id, rate) = (vm.to_uint32(arg(args, 0))?, number(vm, args, 1)?);
            if let Some(f) = core(vm).capture.feeds.get(&id) {
                f.counts.wanted.store(rate.to_bits(), Ordering::Relaxed);
            }
            Ok(Value::Undefined)
        }),
        // `microphoneOpen(number, tap, device)`; `microphoneClose(number)`.
        M::Fn("microphoneOpen", 3, |vm, _, args| {
            let (id, tap, name) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))? as usize, text(vm, args, 2)?);
            let core = core(vm);
            let tell = teller(core, id);
            if let Some(tap) = core.audio.taps.get(tap).cloned() {
                let gone = Arc::new(AtomicBool::new(false));
                core.capture.microphones.insert(id, gone.clone());
                let counts = core.capture.feeds.get(&id).map(|f| f.counts.clone()).unwrap_or_default();
                let _ = std::thread::Builder::new().name("microphone".into()).spawn(move || listen(&name, &tap, &gone, &counts, &tell));
            }
            Ok(Value::Undefined)
        }),
        M::Fn("microphoneClose", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            if let Some(g) = core(vm).capture.microphones.remove(&id) {
                g.store(true, Ordering::Relaxed);
            }
            Ok(Value::Undefined)
        }),
        // Asks the user for something. The answer is news with a number: a
        // slot of a feed is not needed for that.
        M::Fn("consent", 2, |vm, _, args| {
            let (id, question) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            let tell = teller(core(vm), id);
            let answer = js(vm).consents.entry(id).or_default().clone();
            let work = move || {
                let yes = FAKE_CONSENT.load(Ordering::Relaxed) || !rustium_media::is_silent() && rustium_media::ask(&question);
                *locked(&answer) = Some(yes);
                tell();
            };
            let _ = std::thread::Builder::new().name("question".into()).spawn(work);
            Ok(Value::Undefined)
        }),
        M::Fn("consented", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let a = js(vm).consents.get(&id).and_then(|a| *locked(a));
            if a.is_some() {
                js(vm).consents.remove(&id);
            }
            Ok(a.map_or(Value::Undefined, Value::Bool))
        }),
        // Whether a codec can be written.
        M::Fn("records", 1, |vm, _, args| {
            let c = codec(&text(vm, args, 0)?);
            Ok(Value::Bool(c.is_some_and(rustium_media::encodes)))
        }),
        // `recordNew(container, video, audio, taps, video rate, audio rate,
        // constant, key time, key count)`.
        M::Fn("recordNew", 9, |vm, _, args| {
            let container = match text(vm, args, 0)?.as_str() {
                "mp4" => Container::Mp4,
                "webm" => Container::Webm,
                _ => Container::Matroska,
            };
            let (video, audio) = (codec(&text(vm, args, 1)?), codec(&text(vm, args, 2)?));
            let mut taps = taps(vm, arg(args, 3))?;
            let some = |v: f64| (v > 0.0).then_some(v);
            let plan = Plan {
                container,
                video,
                audio,
                channels: 2,
                video_rate: number(vm, args, 4)? as u32,
                audio_rate: number(vm, args, 5)? as u32,
                constant: vm.truthy(arg(args, 6)),
                key_time: some(number(vm, args, 7)?),
                key_count: some(number(vm, args, 8)?).map(|n| n as u32),
            };
            let gates: Vec<_> = taps.iter().map(|_| Arc::new(AtomicBool::new(true))).collect();
            let own = gates.clone();
            let source = move |out: &mut Vec<f32>| {
                let mut parts = Vec::new();
                for ((t, at), on) in taps.iter_mut().zip(&own) {
                    let mut l = locked(t).pull(at, 2, 48000.0);
                    if !on.load(Ordering::Relaxed) {
                        l.fill(0.0);
                    }
                    parts.push(l);
                }
                let n = parts.iter().map(Vec::len).max().unwrap_or(0);
                out.extend((0..n).map(|i| parts.iter().map(|p| p.get(i).copied().unwrap_or(0.0)).sum::<f32>()));
            };
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let core = core(vm);
            let told: Shared<Told> = Arc::default();
            let (news, tell) = (told.clone(), teller(core, id));
            let source: Option<Box<dyn FnMut(&mut Vec<f32>) + Send>> = if audio.is_some() { Some(Box::new(source)) } else { None };
            let recorder = Recorder::new(plan, source, move |n| {
                let mut t = locked(&news);
                match n {
                    // Told only the first time, as it waits to be fetched.
                    News::Bytes(mut b) => {
                        let old = t.bytes.is_empty();
                        t.bytes.append(&mut b);
                        if !old {
                            return;
                        }
                    }
                    News::Flushed(n) => t.flushed.push(n as f64),
                    News::Done => t.end = 1,
                    News::Failed => t.end = 2,
                }
                drop(t);
                tell();
            });
            let Some(recorder) = recorder else { return Ok(Value::Null) };
            core.capture.records.insert(id, Record { recorder, gates, news: told });
            Ok(Value::Num(id as f64))
        }),
        // What is new: the bytes, the numbers of answered requests, and how
        // it ended.
        M::Fn("recordTake", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let Some(r) = core(vm).capture.records.get(&id) else { return Ok(Value::Null) };
            let mut t = locked(&r.news);
            let (bytes, flushed, end) = (std::mem::take(&mut t.bytes), std::mem::take(&mut t.flushed), t.end);
            drop(t);
            if end > 0 {
                core(vm).capture.records.remove(&id);
            }
            let bytes = Value::Obj(vm.new_buffer(bytes));
            let flushed = list(vm, flushed)?;
            Ok(Value::Obj(vm.new_array(vec![bytes, flushed, Value::Num(end as f64)])))
        }),
        // `recordDo(id, what, value, more)`.
        M::Fn("recordDo", 3, |vm, _, args| {
            let (id, what, v) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?, vm.to_uint32(arg(args, 2))?);
            let more = vm.truthy(arg(args, 3));
            let c = &mut core(vm).capture;
            let Some(r) = c.records.get(&id) else { return Ok(Value::Undefined) };
            match what.as_str() {
                // A picture from a feed, which may have to be black.
                "picture" => {
                    if let Some(f) = c.feeds.get_mut(&v) {
                        if let Some(p) = f.picture.clone() {
                            let b = if more {
                                Arc::new(Bitmap { pixels: vec![[0, 0, 0, 255]; p.pixels.len()], vector: None, exact: None, wide: None, ..*p })
                            } else {
                                f.copy.get_or_insert_with(|| Arc::new(Bitmap { exact: None, wide: None, vector: None, ..(*p).clone() })).clone()
                            };
                            r.recorder.picture(b);
                        }
                    }
                }
                "pause" => r.recorder.pause(v != 0),
                "flush" => r.recorder.flush(v as u64),
                "stop" => r.recorder.stop(),
                "gate" => drop(r.gates.get(v as usize).map(|g| g.store(more, Ordering::Relaxed))),
                _ => drop(c.records.remove(&id)),
            }
            Ok(Value::Undefined)
        }),
    ];
    define(vm, o, "natives", NATIVES, None);
}

/// Taps by their numbers, from where they are now.
fn taps(vm: &mut Vm, v: Value) -> Res<Vec<(Shared<Tap>, f64)>> {
    let mut out = Vec::new();
    for n in vm.iter_collect(v)? {
        let n = vm.to_uint32(n)? as usize;
        if let Some(t) = core(vm).audio.taps.get(n).cloned() {
            let at = locked(&t).end() as f64;
            out.push((t, at));
        }
    }
    Ok(out)
}
fn list(vm: &mut Vm, v: Vec<f64>) -> Res {
    let v = v.into_iter().map(Value::Num).collect();
    Ok(Value::Obj(vm.new_array(v)))
}
