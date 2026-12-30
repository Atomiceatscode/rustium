//! Playing: the clock, and the threads that decode ahead of it.

use crate::buffer::{Buffer, Ranges};
use crate::system::{self, Decoder, Speaker};
use crate::lock::Keys;
use crate::raw::Raw;
use crate::{Packet, Track};
use rustium_paint::Bitmap;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Something decoded.
pub enum Decoded {
    Video { pts: f64, duration: f64, bitmap: Bitmap },
    /// A picture as the decoder has it.
    Raw { pts: f64, raw: crate::raw::Raw },
    /// Samples of all channels in turn.
    Audio { pts: f64, rate: u32, channels: u16, samples: Vec<f32> },
}

/// A picture to be shown, with its number.
#[derive(Clone)]
pub struct Frame {
    pub number: u64,
    pub pts: f64,
    pub bitmap: Arc<Bitmap>,
}

/// Plays what is put into its buffers. Its threads end when it is dropped.
pub struct Player {
    shared: Arc<Shared>,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Called on another thread when there is a new picture.
    tell: Box<dyn Fn() + Send + Sync>,
    told: AtomicBool,
}
#[derive(Default)]
struct State {
    /// Sound and pictures.
    audio: Buffer,
    video: Buffer,
    /// Whether everything is there that will come.
    complete: bool,
    quit: bool,
    playing: bool,
    rate: f64,
    volume: f32,
    /// The clock: where it was, and since when it runs.
    base: f64,
    since: Option<Instant>,
    /// Up to where the clock may run without missing something.
    limit: f64,
    /// Counts the jumps, after which decoders start anew.
    jumps: u64,
    frame: Option<Frame>,
    frames: u64,
    dropped: u64,
    /// Which threads have been started.
    has: [bool; 2],
    failed: bool,
    /// What opens encrypted packets, and when the first one is shown, of sound
    /// and of pictures, for which there is no key.
    keys: Keys,
    blocked: [Option<f64>; 2],
    /// Who gets the sound instead of the device.
    tap: Option<Tap>,
    /// Who hears it as well, and whether anyone would without them.
    ear: Option<Tap>,
}
/// Takes samples of all channels in turn, with how many there are and the
/// rate.
pub type Tap = Arc<dyn Fn(&[f32], usize, f64) + Send + Sync>;

impl State {
    fn now(&mut self) -> f64 {
        let Some(s) = self.since else { return self.base };
        let t = self.base + s.elapsed().as_secs_f64() * self.rate;
        if t >= self.limit {
            // Waits for more, or has come to the end.
            (self.base, self.since) = (self.limit, None);
            return self.base;
        }
        t
    }
    fn set_clock(&mut self, t: f64) {
        self.base = t;
        if self.since.is_some() {
            self.since = Some(Instant::now());
        }
    }
    /// Starts or stops the clock after something has changed.
    fn adjust(&mut self) {
        let t = self.now();
        self.base = t;
        let ends = [&self.audio, &self.video].into_iter().filter(|b| !b.is_empty()).map(|b| match b.end_after(t) {
            Some(e) => e,
            None => t,
        });
        let (mut low, mut high) = (f64::INFINITY, t);
        for e in ends {
            (low, high) = (low.min(e), high.max(e));
        }
        // At the end one stream may be shorter than the other.
        self.limit = if self.complete { high.max(self.last()) } else if low.is_finite() { low } else { t };
        self.limit = self.blocked.iter().flatten().fold(self.limit, |a, &b| a.min(b.max(t)));
        self.since = (self.playing && self.rate > 0.0 && self.limit > t).then(Instant::now);
    }
    /// The end of the last thing there.
    fn last(&self) -> f64 {
        let end = |b: &Buffer| b.ranges().last().map_or(0.0, |r| r.1);
        end(&self.audio).max(end(&self.video))
    }
    fn buffer(&mut self, video: bool) -> &mut Buffer {
        if video { &mut self.video } else { &mut self.audio }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn wait<'a>(&self, g: MutexGuard<'a, State>, most: f64) -> MutexGuard<'a, State> {
        let most = Duration::from_secs_f64(most.clamp(0.001, 0.5));
        self.changed.wait_timeout(g, most).unwrap_or_else(|e| e.into_inner()).0
    }
}

impl Player {
    pub fn new(tell: impl Fn() + Send + Sync + 'static) -> Player {
        let state = State { rate: 1.0, volume: 1.0, ..State::default() };
        let shared = Shared { state: Mutex::new(state), changed: Condvar::new(), tell: Box::new(tell), told: AtomicBool::new(false) };
        Player { shared: Arc::new(shared) }
    }

    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut s = self.shared.lock();
        let r = f(&mut s);
        s.adjust();
        drop(s);
        self.shared.changed.notify_all();
        r
    }

    /// Adds packets; `fresh` if they do not continue the last ones.
    pub fn add(&self, packets: Vec<Packet>, fresh: bool) {
        let mut wanted = [false; 2];
        self.change(|s| {
            if fresh {
                s.audio.begin_group();
                s.video.begin_group();
            }
            for p in packets {
                let video = p.track.is_video();
                wanted[video as usize] |= !std::mem::replace(&mut s.has[video as usize], true);
                s.buffer(video).insert(p);
            }
        });
        for video in [false, true] {
            if wanted[video as usize] {
                let shared = self.shared.clone();
                let work = move || if video { show(&shared) } else { sound(&shared) };
                let name = if video { "video" } else { "audio" };
                if thread::Builder::new().name(name.into()).spawn(work).is_err() {
                    self.shared.lock().failed = true;
                }
            }
        }
    }
    pub fn remove(&self, video: bool, from: f64, to: f64) {
        self.change(|s| s.buffer(video).remove(from, to));
    }
    /// Says whether all has come that will.
    pub fn complete(&self, yes: bool) {
        self.change(|s| s.complete = yes);
    }
    pub fn play(&self, yes: bool) {
        self.change(|s| s.playing = yes);
    }
    pub fn seek(&self, t: f64) {
        self.change(|s| {
            (s.base, s.since) = (t, None);
            s.jumps += 1;
            s.blocked = [None; 2];
        });
    }
    /// Gives it the keys for encrypted packets, in place of those before.
    pub fn set_keys(&self, keys: Keys) {
        self.change(|s| {
            s.keys = keys;
            s.blocked = [None; 2];
        });
    }
    /// From when on nothing can be played without another key.
    pub fn blocked(&self) -> Option<f64> {
        self.shared.lock().blocked.iter().flatten().copied().reduce(f64::min)
    }
    pub fn set_rate(&self, rate: f64) {
        self.change(|s| {
            // What has passed counts at the old rate.
            let t = s.now();
            s.set_clock(t);
            s.rate = rate;
        });
    }
    pub fn set_volume(&self, v: f32) {
        self.shared.lock().volume = v;
    }

    /// Has the sound go to someone else.
    pub fn divert(&self, tap: Tap) {
        self.change(|s| s.tap = Some(tap));
    }

    /// Lets someone listen too, whatever the volume is.
    pub fn listen(&self, ear: Tap) {
        self.change(|s| s.ear = Some(ear));
    }

    pub fn time(&self) -> f64 {
        self.shared.lock().now()
    }
    /// Whether time passes.
    pub fn is_running(&self) -> bool {
        let mut s = self.shared.lock();
        s.now();
        s.since.is_some()
    }
    pub fn failed(&self) -> bool {
        self.shared.lock().failed
    }
    pub fn ranges(&self, video: bool) -> Ranges {
        self.shared.lock().buffer(video).ranges()
    }
    /// When the last frame that is there is shown.
    pub fn last(&self, video: bool) -> Option<f64> {
        self.shared.lock().buffer(video).last()
    }
    pub fn bytes(&self, video: bool) -> usize {
        self.shared.lock().buffer(video).bytes
    }
    /// The picture for now, if it is another one than number `seen`. It is
    /// given away, so nobody can ask for it again.
    pub fn frame(&self, seen: u64) -> Option<Frame> {
        self.shared.told.store(false, Ordering::Relaxed);
        self.shared.lock().frame.take().filter(|f| f.number != seen)
    }
    /// How many pictures were shown, and how many came too late.
    pub fn counts(&self) -> (u64, u64) {
        let s = self.shared.lock();
        (s.frames, s.dropped)
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.changed.notify_all();
    }
}

/// Decodes one stream from where the clock is.
struct Stream {
    video: bool,
    decoder: Option<(Arc<Track>, Decoder)>,
    /// What decodes the opacity of the pictures, if they have one, what came
    /// out of it, and the pictures that wait for theirs.
    veil: Option<Decoder>,
    masks: Vec<(f64, Raw)>,
    bare: Vec<Decoded>,
    /// The next packet, by its decoding time.
    at: i64,
    jump: u64,
    /// Whether the decoder has given everything back at the end.
    drained: bool,
    /// Where the stream was entered.
    target: f64,
    /// The end of the last picture that came out.
    end: f64,
    /// Whether the decoder may be holding something back.
    fed: bool,
    /// Whether it had to give that away early, and so needs a key frame.
    redo: bool,
}

enum Step {
    Got(Vec<Decoded>),
    /// Nothing there to decode.
    Empty,
    Broken,
}

impl Stream {
    fn new(video: bool) -> Stream {
        Stream { video, decoder: None, veil: None, masks: Vec::new(), bare: Vec::new(), at: i64::MIN, jump: u64::MAX, drained: false, target: 0.0, end: 0.0, fed: false, redo: false }
    }

    /// Follows a jump of the clock. Whether there was one.
    fn follow(&mut self, s: &mut State) -> bool {
        if self.jump == s.jumps {
            return false;
        }
        let t = s.base;
        let Some(at) = s.buffer(self.video).start_for(t).filter(|_| s.buffer(self.video).end_after(t).is_some()) else {
            // Not there yet; it is looked for again.
            return false;
        };
        (self.jump, self.at, self.target, self.drained) = (s.jumps, at, t, false);
        (self.end, self.fed, self.redo) = (t, false, false);
        self.flush();
        true
    }
    fn flush(&mut self) {
        if let Some((_, d)) = &mut self.decoder {
            d.flush();
        }
        if let Some(d) = &mut self.veil {
            d.flush();
        }
        self.masks.clear();
        self.bare.clear();
    }

    /// Gives pictures the opacity that came apart from them. Those whose
    /// opacity isn't there yet wait for it, unless this is the end.
    fn cover(&mut self, new: Vec<Decoded>, veils: Vec<Decoded>, end: bool) -> Vec<Decoded> {
        if self.veil.is_none() {
            return new;
        }
        self.masks.extend(veils.into_iter().filter_map(|d| if let Decoded::Raw { pts, raw } = d { Some((pts, raw)) } else { None }));
        self.bare.extend(new);
        let last = self.masks.iter().fold(f64::MIN, |l, m| l.max(m.0));
        let mut out = Vec::new();
        for mut d in std::mem::take(&mut self.bare) {
            if let Decoded::Video { pts, bitmap, .. } = &mut d {
                match self.masks.iter().position(|m| (m.0 - *pts).abs() < 0.0005) {
                    Some(i) => veil(bitmap, &self.masks.swap_remove(i).1),
                    None if !end && last < *pts => {
                        self.bare.push(d);
                        continue;
                    }
                    None => {}
                }
            }
            out.push(d);
        }
        if self.masks.len() > 32 {
            self.masks.drain(..16);
        }
        out
    }

    fn next(&mut self, s: &mut State) -> Option<Packet> {
        if self.jump != s.jumps || s.blocked[self.video as usize].is_some() {
            return None;
        }
        let b = s.buffer(self.video);
        let (mut t, mut p) = b.from(self.at)?;
        if std::mem::take(&mut self.redo) && !p.key {
            // Decodes again what this one refers to, but shows only what is
            // new.
            self.target = self.target.max(self.end - 0.001);
            let pts = p.pts;
            self.flush();
            let at = s.buffer(self.video).start_for(pts)?;
            let b = s.buffer(self.video);
            (t, p) = b.from(at)?;
        }
        let mut p = p.clone();
        if let Some(l) = &p.lock {
            let Some(key) = s.keys.get(&l.guard.key) else {
                (self.at, s.blocked[self.video as usize]) = (t, Some(p.pts));
                s.adjust();
                return None;
            };
            match l.open(&p.data, key) {
                Ok(d) => p.data = d.into(),
                Err(_) => s.failed = true,
            }
        }
        self.at = t + 1;
        Some(p)
    }

    /// Makes the decoder give away what it holds back for the right order,
    /// since nothing more comes for now.
    fn squeeze(&mut self) -> Vec<Decoded> {
        (self.fed, self.redo) = (false, true);
        self.drain()
    }
    fn drain(&mut self) -> Vec<Decoded> {
        let Some((t, d)) = &mut self.decoder else { return Vec::new() };
        let (t, out) = (t.clone(), d.drain());
        let veils = self.veil.as_mut().map_or_else(Vec::new, |d| d.drain());
        let mut out = self.cover(out, veils, true);
        fit(&mut out, &t);
        out
    }

    /// Decodes one packet, without holding up the others.
    fn step(&mut self, p: Option<Packet>, complete: bool) -> Step {
        let Some(p) = p else {
            if !complete || self.drained {
                return Step::Empty;
            }
            self.drained = true;
            return if self.decoder.is_some() { Step::Got(self.drain()) } else { Step::Empty };
        };
        (self.drained, self.fed) = (false, true);
        let mut out = Vec::new();
        if self.decoder.as_ref().is_none_or(|(t, _)| !Arc::ptr_eq(t, &p.track)) {
            out = self.drain();
            (self.decoder, self.veil) = (None, None);
            match Decoder::new(&p.track) {
                Some(d) => self.decoder = Some((p.track.clone(), d)),
                None => return Step::Broken,
            }
        }
        if let Some((t, d)) = &mut self.decoder {
            let t = t.clone();
            let (mut new, mut veils) = (Vec::new(), Vec::new());
            d.push(&p, &mut new);
            if let Some(a) = p.alpha.clone() {
                if self.veil.is_none() {
                    self.veil = Decoder::raw(&t, false);
                }
                if let Some(d) = &mut self.veil {
                    d.push(&Packet { data: a, alpha: None, ..p }, &mut veils);
                }
            }
            let mut new = self.cover(new, veils, false);
            fit(&mut new, &t);
            out.extend(new);
        }
        Step::Got(out)
    }
}
/// Pixels are not always square, so the file has the last word on the size.
fn fit(list: &mut [Decoded], t: &Track) {
    let Some((width, height)) = t.size() else { return };
    for d in list {
        if let Decoded::Video { bitmap, .. } = d {
            turn(bitmap, t.turn);
            bitmap.size = (width as f32, height as f32);
        }
    }
}

/// Takes the brightness of one picture for the opacity of another.
fn veil(b: &mut Bitmap, mask: &Raw) {
    let (w, h) = (b.width as usize, b.height as usize);
    let Some(&(start, line)) = mask.planes.first().filter(|_| mask.size == (w, h) && mask.layout.bits == 8) else { return };
    if mask.bytes.len() < start + line * h.saturating_sub(1) + w {
        return;
    }
    let mut exact = Vec::with_capacity(w * h);
    for (y, row) in b.pixels.chunks_exact_mut(w.max(1)).enumerate() {
        for (p, &a) in row.iter_mut().zip(&mask.bytes[start + line * y..]) {
            let c = p.map(|c| (c as u32 * a as u32 + 127) as u32 / 255).map(|c| c as u8);
            exact.push([p[0], p[1], p[2], a]);
            *p = [c[0], c[1], c[2], a];
        }
    }
    b.exact = Some(rustium_paint::Exact::Pixels(exact.into()));
}

/// Turns a picture to the right by some quarters.
fn turn(b: &mut Bitmap, quarters: u8) {
    let (w, h) = (b.width as usize, b.height as usize);
    if quarters > 0 {
        b.exact = None;
    }
    let old = &b.pixels;
    b.pixels = match quarters {
        1 => (0..w).flat_map(|x| (0..h).rev().map(move |y| old[y * w + x])).collect(),
        2 => old.iter().rev().copied().collect(),
        3 => (0..w).rev().flat_map(|x| (0..h).map(move |y| old[y * w + x])).collect(),
        _ => return,
    };
    if quarters % 2 == 1 {
        (b.width, b.height) = (b.height, b.width);
    }
}

/// How many pictures are kept ready.
const AHEAD: usize = 4;

/// The thread for pictures.
fn show(shared: &Shared) {
    let _system = system::enter();
    let mut stream = Stream::new(true);
    let mut ready: VecDeque<(f64, f64, Arc<Bitmap>)> = VecDeque::new();
    // After a jump, the first picture is shown at once.
    let mut first = true;
    let mut s = shared.lock();
    loop {
        if s.quit {
            return;
        }
        if stream.follow(&mut s) {
            ready.clear();
            first = true;
        }
        let now = s.now();
        // Pictures whose time is over are never seen.
        while ready.get(1).is_some_and(|f| f.0 <= now) {
            ready.pop_front();
            s.dropped += 1;
        }
        let due = ready.front().is_some_and(|f| f.0 <= now + 0.002) || first && !ready.is_empty();
        if due {
            if let Some((pts, _, bitmap)) = ready.pop_front() {
                first = false;
                s.frames += 1;
                s.frame = Some(Frame { number: s.frames, pts, bitmap });
                drop(s);
                // Once is enough until somebody has looked.
                if !shared.told.swap(true, Ordering::Relaxed) {
                    (shared.tell)();
                }
                s = shared.lock();
            }
            continue;
        }
        let wait = match ready.front() {
            Some(f) if s.since.is_some() => (f.0 - now) / s.rate.max(0.01),
            _ => 0.5,
        };
        if ready.len() >= AHEAD {
            s = shared.wait(s, wait);
            continue;
        }
        let free = s.blocked[1].is_none();
        let packet = stream.next(&mut s);
        let blocked = s.blocked[1].is_some();
        let complete = s.complete && !blocked;
        if free && blocked {
            drop(s);
            (shared.tell)();
            s = shared.lock();
        }
        let starved = packet.is_none() && !complete && stream.fed && ready.is_empty() && stream.jump == s.jumps;
        let starved = starved && (first || s.playing && s.since.is_none());
        drop(s);
        match if starved { Step::Got(stream.squeeze()) } else { stream.step(packet, complete) } {
            Step::Got(list) => {
                for d in list {
                    if let Decoded::Video { pts, duration, bitmap } = d {
                        stream.end = stream.end.max(pts + duration);
                        if pts + duration > stream.target + 0.0005 {
                            let at = ready.iter().position(|f| f.0 > pts).unwrap_or(ready.len());
                            ready.insert(at, (pts, duration, Arc::new(bitmap)));
                        }
                    }
                }
                s = shared.lock();
            }
            Step::Empty => {
                s = shared.lock();
                if !s.quit && stream.jump == s.jumps || s.video.end_after(s.base).is_none() {
                    s = shared.wait(s, wait);
                }
            }
            Step::Broken => {
                shared.lock().failed = true;
                (shared.tell)();
                return;
            }
        }
    }
}

/// The thread for sound, which also keeps the clock right.
fn sound(shared: &Shared) {
    let _system = system::enter();
    let mut stream = Stream::new(false);
    let mut speaker: Option<Speaker> = None;
    // Decoded samples, and the time of the first of them.
    let mut ready: VecDeque<f32> = VecDeque::new();
    let (mut from, mut rate, mut channels) = (0.0, 48000, 2u16);
    // Without a device, pictures go on by the clock of the system.
    let mut mute = false;
    let mut s = shared.lock();
    loop {
        if s.quit {
            return;
        }
        if stream.follow(&mut s) {
            ready.clear();
            from = stream.target;
            if let Some(p) = &mut speaker {
                p.stop(true);
            }
        }
        let now = s.now();
        let (speed, volume) = (s.rate, s.volume);
        let running = s.since.is_some();
        let (mut tap, ear) = (s.tap.clone(), s.ear.clone());
        if ear.is_some() && tap.is_none() && (mute || crate::is_silent()) {
            // Goes nowhere but there.
            tap = Some(Arc::new(|_, _, _| {}));
        }
        if tap.is_some() {
            // It goes by the clock of the system then.
            (speaker, mute) = (None, false);
        }
        let held = ready.len() as f64 / (rate as f64 * channels as f64);
        // A second is enough ahead.
        if held < 1.0 && !mute {
            let free = s.blocked[0].is_none();
            let packet = stream.next(&mut s);
            let blocked = s.blocked[0].is_some();
            let complete = s.complete && !blocked;
            drop(s);
            if free && blocked {
                (shared.tell)();
            }
            match stream.step(packet, complete) {
                Step::Got(list) => {
                    for d in list {
                        let Decoded::Audio { pts, rate: r, channels: c, samples } = d else { continue };
                        if (r, c) != (rate, channels) || speaker.is_none() && tap.is_none() {
                            ready.clear();
                            (rate, channels) = (r, c);
                            speaker = if crate::is_silent() || tap.is_some() { None } else { Speaker::open(rate, channels) };
                            mute = speaker.is_none() && tap.is_none();
                        }
                        let per = channels as usize;
                        let step = rate as f64 * per as f64;
                        let mut skip = 0;
                        if ready.is_empty() {
                            // Begins exactly where it was asked to.
                            let late = ((from.max(stream.target) - pts) * rate as f64).round();
                            skip = (late.max(0.0) as usize * per).min(samples.len());
                            from = pts + skip as f64 / step;
                        } else {
                            // Gaps in the stream are silent.
                            let gap = pts - (from + ready.len() as f64 / step);
                            if gap > 0.02 {
                                let n = (gap.min(2.0) * rate as f64) as usize * per;
                                ready.extend(std::iter::repeat_n(0.0, n));
                            }
                        }
                        ready.extend(&samples[skip..]);
                    }
                    s = shared.lock();
                    if held < 0.2 {
                        continue;
                    }
                }
                Step::Empty => {
                    s = shared.lock();
                    if blocked && ready.is_empty() {
                        s = shared.wait(s, 0.1);
                        continue;
                    }
                }
                Step::Broken => {
                    shared.lock().failed = true;
                    (shared.tell)();
                    return;
                }
            }
            if s.quit || stream.jump != s.jumps {
                if !s.quit && s.audio.end_after(s.base).is_none() {
                    s = shared.wait(s, 0.1);
                }
                continue;
            }
        }
        if let Some(tap) = tap.filter(|_| running) {
            drop(s);
            let per = channels as usize;
            let due = ((now + 0.03 * speed - from) * rate as f64).max(0.0) as usize * per;
            let mut part: Vec<f32> = ready.drain(..due.min(ready.len())).collect();
            if let Some(e) = ear.filter(|_| !part.is_empty()) {
                e(&part, per, rate as f64 * speed);
            }
            part.iter_mut().for_each(|x| *x *= volume);
            from += (part.len() / per) as f64 / rate as f64;
            if !part.is_empty() {
                tap(&part, per, rate as f64 * speed);
            }
            s = shared.lock();
            s = shared.wait(s, 0.005);
            continue;
        }
        let Some(p) = &mut speaker else {
            s = shared.wait(s, 0.1);
            continue;
        };
        if !running {
            p.stop(false);
            s = shared.wait(s, 0.2);
            continue;
        }
        drop(s);
        // What is in the device already is heard first.
        let heard = from - p.queued() * speed;
        let off = heard - now;
        let per = channels as usize;
        if off < -0.08 {
            // Too late: leaves something out.
            let n = ((-off * rate as f64) as usize * per).min(ready.len());
            ready.drain(..n);
            from += n as f64 / (rate as f64 * per as f64);
        }
        let copy: Vec<f32> = if ear.is_some() { ready.iter().take((0.3 * speed * rate as f64) as usize * per).copied().collect() } else { Vec::new() };
        let used = p.play(&mut ready, volume, speed, off.max(0.0));
        if let Some(e) = ear.filter(|_| used > 0) {
            e(&copy[..used.min(copy.len())], per, rate as f64 * speed);
        }
        from += used as f64 / (rate as f64 * per as f64);
        s = shared.lock();
        // Small differences between the two clocks add up.
        let now = s.now();
        let heard = from - p.queued() * speed;
        if s.since.is_some() && stream.jump == s.jumps && (0.02..0.08).contains(&(heard - now).abs()) {
            s.set_clock(heard.max(0.0));
        }
        s = shared.wait(s, 0.01);
    }
}
