//! What the boot code needs for `<video>`, `<audio>` and media sources: a
//! player for each element, by number.

use super::*;
use crate::core::Dirty;
use crate::fetcher::{Kind as Load, Payload, Reply};
use rustium_media::{Broken, Codec, Demuxer, Item, Packet, Player};
use rustium_paint::Bitmap;
use rustium_audio::Tap;
use std::sync::{Arc, Mutex};

pub(crate) struct Media {
    player: Arc<Player>,
    feed: Arc<Mutex<Feed>>,
    node: NodeId,
    /// The number of the last picture taken from the player.
    seen: u64,
    /// Whether a poster is shown instead.
    hidden: bool,
    /// The last picture, and whether scripts may look at it.
    pub picture: Option<Rc<Bitmap>>,
    pub clean: bool,
    /// Where the sound goes, if an audio context has it.
    tap: Option<Arc<Mutex<Tap>>>,
}

/// What goes into a player, which may come from a worker.
struct Feed {
    player: Arc<Player>,
    sources: HashMap<u32, Source>,
    /// Whether a media source has ended, so that all streams last as long as
    /// the longest.
    ended: bool,
    /// All of a file has come.
    whole: bool,
    /// What files have said about their keys, until scripts are told.
    secrets: Vec<(&'static str, Vec<u8>)>,
}
/// Players on their way to workers.
type Shared = (Arc<Player>, Arc<Mutex<Feed>>);
static SHARED: Mutex<Vec<(u32, Shared)>> = Mutex::new(Vec::new());

/// Makes room for the player of an element, or of one elsewhere.
fn install(vm: &mut Vm, node: NodeId, shared: impl FnOnce(&Core, u32) -> Shared) -> u32 {
    js(vm).next_id += 1;
    let id = js(vm).next_id;
    let core = core(vm);
    let (player, feed) = shared(core, id);
    core.media.insert(id, Media { player, feed, node, seen: 0, hidden: false, picture: None, clean: true, tap: None });
    id
}

/// Where data comes from: the file of the element, or a source buffer.
struct Source {
    demuxer: Demuxer,
    /// For sound and for pictures: the time of the last packet, and whether
    /// nothing can be used before the next key frame.
    last: [Option<f64>; 2],
    need_key: [bool; 2],
    /// Which of the two it has.
    has: [bool; 2],
    /// What comes next does not continue what came before.
    fresh: bool,
    /// The end of what has come since then.
    end: f64,
}

/// The part of the time line that is wanted, and how it is moved.
struct Window {
    offset: f64,
    from: f64,
    to: f64,
    /// Pieces follow each other whatever their times are.
    sequence: bool,
}

impl Media {
    pub fn node(&self) -> NodeId {
        self.node
    }
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
    /// Shows a picture that does not come from the player.
    pub fn show(&mut self, b: Rc<Bitmap>, clean: bool) {
        (self.picture, self.clean) = (Some(b), clean);
    }
    /// Has a tap hear what is played, if scripts may.
    pub fn listen(&self, tap: Arc<Mutex<Tap>>) {
        let clean = self.clean;
        self.player.listen(Arc::new(move |l, channels, rate| {
            let mut t = tap.lock().unwrap_or_else(|e| e.into_inner());
            if clean { t.pour(l, channels, rate) } else { t.pour(&vec![0.0; l.len()], channels, rate) }
        }));
    }
    /// Has the sound go to an audio context, which hears nothing of files that
    /// scripts may not read.
    fn divert(&self) {
        let Some(tap) = self.tap.clone() else { return };
        let clean = self.clean;
        self.player.divert(Arc::new(move |l, channels, rate| {
            let mut t = tap.lock().unwrap_or_else(|e| e.into_inner());
            if clean {
                t.pour(l, channels, rate);
            } else {
                t.pour(&vec![0.0; l.len()], channels, rate);
            }
        }));
    }
    fn feed(&self) -> std::sync::MutexGuard<'_, Feed> {
        self.feed.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Feed {
    /// The source with a number, which may be new. The file is 0.
    fn source(&mut self, n: u32) -> &mut Source {
        self.sources.entry(n).or_insert_with(|| Source {
            demuxer: if n == 0 { Demuxer::new() } else { Demuxer::strict() },
            last: [None; 2],
            need_key: [true; 2],
            has: [false; 2],
            fresh: true,
            end: 0.0,
        })
    }

    /// Reads bytes into the player. Returns what the file said of itself.
    fn push(&mut self, source: u32, bytes: &[u8], w: &mut Window) -> Result<Option<Item>, Broken> {
        self.source(source);
        let Some(s) = self.sources.get_mut(&source) else { return Ok(None) };
        let mut items = Vec::new();
        let result = s.demuxer.push(bytes, &mut items);
        let mut start = None;
        let mut list: Vec<Packet> = Vec::new();
        for i in items {
            let mut p = match i {
                Item::Packet(p) => p,
                Item::Secret(kind, data) => {
                    self.secrets.push((kind, data));
                    continue;
                }
                i => {
                    if let Item::Start { tracks, .. } = &i {
                        s.need_key = [true; 2];
                        let has = [false, true].map(|v| tracks.iter().any(|t| t.is_video() == v));
                        if source != 0 && s.has != [false; 2] && s.has != has {
                            return Err(Broken("other streams than before"));
                        }
                        for t in tracks {
                            s.has[t.is_video() as usize] = true;
                        }
                    }
                    // The first counts, as it is what is shown first.
                    start.get_or_insert(i);
                    continue;
                }
            };
            let k = p.track.is_video() as usize;
            if w.sequence && s.fresh && s.last == [None; 2] {
                w.offset = s.end - p.pts;
            }
            p.dts += w.offset;
            p.pts += w.offset;
            if s.last[k].is_some_and(|l| p.dts < l - 0.001 || p.dts > l + (2.0 * p.duration).max(0.5)) {
                // A jump: a new run begins here for all streams.
                self.player.add(std::mem::take(&mut list), s.fresh);
                (s.last, s.need_key, s.fresh) = ([None; 2], [true; 2], true);
                if w.sequence {
                    let more = s.end - p.pts;
                    w.offset += more;
                    p.dts += more;
                    p.pts += more;
                }
            }
            s.last[k] = Some(p.dts);
            if p.pts < w.from - 0.0005 || p.pts + p.duration > w.to + 0.0005 {
                s.need_key[k] = true;
                continue;
            }
            if s.need_key[k] && !p.key {
                continue;
            }
            s.need_key[k] = false;
            s.end = s.end.max(p.pts + p.duration);
            list.push(p);
        }
        if !list.is_empty() {
            self.player.add(list, s.fresh);
            s.fresh = false;
        }
        result.map(|()| start)
    }

    fn ranges(&self, source: Option<u32>) -> Vec<(f64, f64)> {
        let has = self.has(source);
        let mut all: Vec<_> = [false, true].into_iter().filter(|&v| has[v as usize]).map(|v| self.player.ranges(v)).collect();
        // Streams that turned out to have nothing do not count.
        if self.whole && source.is_none() && all.iter().any(|l| !l.is_empty()) {
            all.retain(|l| !l.is_empty());
        }
        if self.ended {
            let end = all.iter().filter_map(|l| l.last()).map(|r| r.1).fold(0.0, f64::max);
            all.iter_mut().filter_map(|l| l.last_mut()).for_each(|r| r.1 = end);
        }
        all.into_iter().reduce(|a, b| common(&a, &b)).unwrap_or_default()
    }
    /// Whether there is sound and whether there are pictures.
    fn has(&self, source: Option<u32>) -> [bool; 2] {
        match source {
            Some(s) => self.sources.get(&s).map_or([false; 2], |s| s.has),
            None => self.sources.values().fold([false; 2], |a, s| [a[0] | s.has[0], a[1] | s.has[1]]),
        }
    }
}

/// Where two lists of ranges overlap.
fn common(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let r = (x.0.max(y.0), x.1.min(y.1));
            if r.0 < r.1 {
                out.push(r);
            }
        }
    }
    out
}

impl Core {
    /// Takes over the picture of a player that has a new one.
    fn take_picture(&mut self, id: u32) {
        let Some(m) = self.media.get_mut(&id) else { return };
        let Some(f) = m.player.frame(m.seen) else { return };
        m.seen = f.number;
        let b = Rc::new(std::sync::Arc::try_unwrap(f.bitmap).unwrap_or_else(|b| (*b).clone()));
        m.picture = Some(b.clone());
        if !m.hidden {
            let n = m.node;
            self.show_video(n, b);
        }
    }
    pub(super) fn show_video(&mut self, n: NodeId, b: Rc<Bitmap>) {
        let key = format!("video:{}", n.0);
        let old = self.res.images.insert(key, b.clone());
        if old.is_none_or(|o| o.size != b.size) {
            self.mark(Dirty::Layout);
        } else {
            self.canvas_changed = true;
        }
    }
    /// What a video shows now.
    pub(crate) fn video_picture(&mut self, n: NodeId) -> Option<(Rc<Bitmap>, bool)> {
        let id = *self.media.iter().find(|(_, m)| m.node == n)?.0;
        self.take_picture(id);
        let m = self.media.get(&id)?;
        Some((m.picture.clone()?, m.clean))
    }
}

/// A player says that it has a new picture, or that it has failed.
pub(crate) fn media_news(vm: &mut Vm, id: u32) {
    core(vm).take_picture(id);
    if core(vm).media.contains_key(&id) {
        enter(vm);
        if let Err(e) = hosted(vm, "mediaNews", &[Value::Num(id as f64)]) {
            report(vm, e);
        }
        checkpoint(vm);
    }
}

/// Somebody clicked at a point of an element with controls.
pub(crate) fn media_click(vm: &mut Vm, n: NodeId, x: f32, y: f32) {
    let args = [wrap(vm, n), Value::Num(x as f64), Value::Num(y as f64), Value::Num(rustium_paint::CONTROLS as f64)];
    if let Err(e) = hosted(vm, "mediaClick", &args) {
        report(vm, e);
    }
}

fn media<'a>(vm: &'a mut Vm, args: &[Value]) -> Res<&'a mut Media> {
    let id = vm.to_uint32(arg(args, 0))?;
    if !core(vm).media.contains_key(&id) {
        return Err(vm.type_error("no such player"));
    }
    match core(vm).media.get_mut(&id) {
        Some(m) => Ok(m),
        None => unreachable!(),
    }
}

fn list(vm: &mut Vm, v: impl IntoIterator<Item = f64>) -> Res {
    let v = v.into_iter().map(Value::Num).collect();
    Ok(Value::Obj(vm.new_array(v)))
}

pub(crate) fn divert(core: &mut Core, id: u32, tap: Arc<Mutex<Tap>>) {
    if let Some(m) = core.media.get_mut(&id) {
        m.tap = Some(tap);
        m.divert();
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        M::Fn("attribute", 2, |vm, _, args| {
            let (n, name) = (node_arg(vm, args, 0)?, text(vm, args, 1)?);
            let v = core(vm).doc.attr(n, &name).map(str::to_string);
            nullable_string(vm, v)
        }),
        M::Fn("mediaNew", 1, |vm, _, args| {
            let node = node_arg(vm, args, 0)?;
            let id = install(vm, node, |core, id| {
                let (deliver, load) = (core.env.fetcher.deliver(), core.load);
                let player = Arc::new(Player::new(move || deliver(Reply { load, kind: Load::Media(id), result: Ok(Payload::Nothing) })));
                let feed = Feed { player: player.clone(), sources: HashMap::default(), ended: false, whole: false, secrets: Vec::new() };
                (player, Arc::new(Mutex::new(feed)))
            });
            Ok(Value::Num(id as f64))
        }),
        // A number by which another thread gets at a player, and the player for
        // such a number.
        M::Fn("mediaShare", 1, |vm, _, args| {
            static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let m = media(vm, args)?;
            let shared = (m.player.clone(), m.feed.clone());
            let n = LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            SHARED.lock().unwrap_or_else(|e| e.into_inner()).push((n, shared));
            Ok(Value::Num(n as f64))
        }),
        M::Fn("mediaJoin", 1, |vm, _, args| {
            let n = vm.to_uint32(arg(args, 0))?;
            let mut all = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            let Some(i) = all.iter().position(|s| s.0 == n) else { return Ok(Value::Null) };
            let shared = all.swap_remove(i).1;
            drop(all);
            let node = NodeId(0);
            Ok(Value::Num(install(vm, node, |_, _| shared) as f64))
        }),
        M::Fn("mediaDrop", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let core = core(vm);
            if let Some(m) = core.media.remove(&id) {
                m.player.play(false);
                core.res.images.remove(&format!("video:{}", m.node.0));
                core.mark(Dirty::Layout);
            }
            Ok(Value::Undefined)
        }),
        // `mediaPush(id, source, bytes, offset, from, to, sequence)` gives
        // whether all is well, the offset, and what the file says of itself:
        // its length, the size of the pictures, and the codecs.
        M::Fn("mediaPush", 7, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let bytes = vm.view_bytes(arg(args, 2)).unwrap_or_default();
            let (offset, from, to) = (number(vm, args, 3)?, number(vm, args, 4)?, number(vm, args, 5)?);
            let sequence = vm.truthy(arg(args, 6));
            let mut w = Window { offset, from, to, sequence };
            let r = media(vm, args)?.feed().push(source, &bytes, &mut w);
            let ok = r.is_ok();
            if let Err(Broken(why)) = &r {
                core(vm).log("error", &format!("A media file cannot be played: {why}."));
            }
            let mut out = vec![Value::Bool(ok), Value::Num(w.offset)];
            if let Ok(Some(Item::Start { tracks, duration })) = r {
                out.push(Value::Num(duration.unwrap_or(f64::NAN)));
                let size = tracks.iter().find_map(|t| t.size());
                let (w, h) = size.unwrap_or_default();
                out.extend([Value::Num(w as f64), Value::Num(h as f64)]);
                for v in [false, true] {
                    out.push(Value::Bool(tracks.iter().any(|t| t.is_video() == v)));
                }
                // Without a decoder for any stream, there is nothing to show.
                let good = |c: Codec| rustium_media::decodes(c);
                out.push(Value::Bool(tracks.iter().any(|t| good(t.codec))));
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // What was said about keys since the last time: the kind and the data.
        M::Fn("mediaSecrets", 1, |vm, _, args| {
            let l = std::mem::take(&mut media(vm, args)?.feed().secrets);
            let mark = vm.mark();
            let mut out = Vec::new();
            for (kind, data) in l {
                let kind = vm.new_str(kind);
                vm.keep(kind);
                let data = Value::Obj(vm.new_buffer(data));
                vm.keep(data);
                out.extend([kind, data]);
            }
            let l = Value::Obj(vm.new_array(out));
            vm.release(mark);
            Ok(l)
        }),
        // `giveKeys(element, list)`: names of keys and the keys, in turn.
        M::Fn("giveKeys", 2, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let l = vm.iter_collect(arg(args, 1))?;
            let mut keys = rustium_media::lock::Keys::new();
            for p in l.chunks_exact(2) {
                let (id, key) = (vm.view_bytes(p[0]).unwrap_or_default(), vm.view_bytes(p[1]).unwrap_or_default());
                if let Ok(k) = key[..].try_into() {
                    keys.insert(id.to_vec(), k);
                }
            }
            if let Some(m) = core(vm).media.values().find(|m| m.node == n) {
                m.player.set_keys(keys);
            }
            Ok(Value::Undefined)
        }),
        // Forgets a piece that is not complete, and the kind of file if the
        // last argument is true.
        M::Fn("mediaReset", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let other = vm.truthy(arg(args, 2));
            if let Some(s) = media(vm, args)?.feed().sources.get_mut(&source) {
                if other { s.demuxer = Demuxer::strict() } else { s.demuxer.reset() }
                (s.last, s.need_key, s.fresh) = ([None; 2], [true; 2], true);
            }
            Ok(Value::Undefined)
        }),
        // `mediaRemove(id, source, from, to)`; the source goes too if `to` is
        // not a number.
        M::Fn("mediaRemove", 4, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let (from, to) = (number(vm, args, 2)?, number(vm, args, 3)?);
            let mut m = media(vm, args)?.feed();
            let has = m.sources.get(&source).map_or([false; 2], |s| s.has);
            for k in (0..2).filter(|&k| has[k]) {
                m.player.remove(k == 1, from, if to.is_nan() { f64::INFINITY } else { to });
            }
            if to.is_nan() {
                m.sources.remove(&source);
            }
            Ok(Value::Undefined)
        }),
        // Begins and ends of what is there, for a source or for all.
        M::Fn("mediaBuffered", 1, |vm, _, args| {
            let source = if arg(args, 1).is_undefined() { None } else { Some(vm.to_uint32(arg(args, 1))?) };
            let r = media(vm, args)?.feed().ranges(source);
            list(vm, r.into_iter().flat_map(|r| [r.0, r.1]))
        }),
        // When the last frame of a source is shown.
        M::Fn("mediaLast", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let mut m = media(vm, args)?.feed();
            let has = m.sources.get(&source).map_or([false; 2], |s| s.has);
            let all = [false, true].iter().filter(|&&v| has[v as usize]).filter_map(|&v| m.player.last(v));
            Ok(Value::Num(all.fold(0.0, f64::max)))
        }),
        // When the longest stream of a source ends.
        M::Fn("mediaEnd", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let mut m = media(vm, args)?.feed();
            let has = m.has(Some(source));
            let ends = [false, true].into_iter().filter(|&v| has[v as usize]).filter_map(|v| m.player.ranges(v).last().map(|r| r.1));
            Ok(Value::Num(ends.fold(0.0, f64::max)))
        }),
        // Whether only a part of a piece with packets has come.
        M::Fn("mediaWithin", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let within = media(vm, args)?.feed().source(source).demuxer.is_within();
            Ok(Value::Bool(within))
        }),
        // Where the next piece goes if they follow each other. Without a
        // time, it goes where the last one ended.
        M::Fn("mediaPlace", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let to = if arg(args, 2).is_undefined() { None } else { Some(number(vm, args, 2)?) };
            let mut feed = media(vm, args)?.feed();
            let s = feed.source(source);
            s.end = to.unwrap_or(s.end);
            (s.last, s.need_key, s.fresh) = ([None; 2], [true; 2], true);
            Ok(Value::Undefined)
        }),
        M::Fn("mediaBytes", 2, |vm, _, args| {
            let source = vm.to_uint32(arg(args, 1))?;
            let mut m = media(vm, args)?.feed();
            let has = m.sources.get(&source).map_or([false; 2], |s| s.has);
            let n: usize = [false, true].iter().filter(|&&v| has[v as usize]).map(|&v| m.player.bytes(v)).sum();
            Ok(Value::Num(n as f64))
        }),
        M::Fn("mediaControl", 3, |vm, _, args| {
            let (what, v) = (text(vm, args, 1)?, number(vm, args, 2)?);
            let m = media(vm, args)?;
            match what.as_str() {
                "play" => m.player.play(v != 0.0),
                "seek" => m.player.seek(v),
                "rate" => m.player.set_rate(v),
                "volume" => m.player.set_volume(v as f32),
                "complete" => {
                    m.player.complete(v != 0.0);
                    let mut f = m.feed();
                    let file = f.sources.contains_key(&0);
                    (f.ended, f.whole) = (v != 0.0 && !file, v != 0.0 && file);
                }
                "clean" => {
                    m.clean = v != 0.0;
                    m.divert();
                }
                "hidden" => {
                    m.hidden = v != 0.0;
                    let (n, b) = (m.node, m.picture.clone());
                    let shown = !m.hidden;
                    if let Some(b) = b.filter(|_| shown) {
                        core(vm).show_video(n, b);
                    }
                }
                _ => {}
            }
            Ok(Value::Undefined)
        }),
        // The time, whether it passes, whether playing has failed, the numbers
        // of pictures shown and left out, the size of the last one, and when it
        // cannot go on without another key.
        M::Fn("mediaState", 1, |vm, _, args| {
            let m = media(vm, args)?;
            let size = m.picture.as_ref().map_or((0.0, 0.0), |b| b.size);
            let p = &m.player;
            let (shown, late) = p.counts();
            let r = [p.time(), p.is_running() as u8 as f64, p.failed() as u8 as f64, shown as f64, late as f64, size.0 as f64, size.1 as f64, p.blocked().unwrap_or(f64::INFINITY)];
            list(vm, r)
        }),
        // `mediaControls(element, shown, playing, muted, done, loaded)`.
        M::Fn("mediaControls", 6, |vm, _, args| {
            let key = format!("video:{}", node_arg(vm, args, 0)?.0);
            let (shown, playing, muted) = (vm.truthy(arg(args, 1)), vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
            let (done, loaded) = (number(vm, args, 4)? as f32, number(vm, args, 5)? as f32);
            let core = core(vm);
            let new = shown.then_some(rustium_paint::Controls { playing, muted, done, loaded });
            if core.res.controls.get(&key) != new.as_ref() {
                match new {
                    Some(k) => core.res.controls.insert(key, k),
                    None => core.res.controls.remove(&key),
                };
                core.canvas_changed = true;
            }
            Ok(Value::Undefined)
        }),
        M::Fn("imageState", 2, super::html::image_state),
        // Something about an image was changed before.
        M::Fn("updateImage", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let core_ = core(vm);
            if core_.doc.element(n).is_some_and(|e| e.wanted.as_ref().is_some_and(|w| w.due)) {
                core_.update_image(n);
            }
            settle(vm);
            Ok(Value::Undefined)
        }),
        M::Fn("defers", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let lazy = core(vm).defers(n);
            settle(vm);
            Ok(Value::Bool(lazy))
        }),
        // An element with `loading=lazy` has come near the viewport.
        M::Fn("wakeLazy", 1, |vm, _, args| {
            let n = node_arg(vm, args, 0)?;
            let woke = super::frames::wake(vm, n);
            settle(vm);
            Ok(Value::Bool(woke))
        }),
        // Whether a type can be played: 0 no, 1 maybe, 2 probably.
        M::Fn("holdLoad", 1, |vm, _, args| {
            js(vm).scripts.holds += vm.to_int32(arg(args, 0))?;
            Ok(Value::Undefined)
        }),
        M::Fn("canPlay", 2, |vm, _, args| {
            let t = text(vm, args, 0)?;
            let source = vm.truthy(arg(args, 1));
            Ok(Value::Num(rustium_media::can_play(&t, source) as u8 as f64))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
