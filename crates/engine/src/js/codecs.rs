//! What the classes of WebCodecs (`boot/codecs.js`) need: codecs with a thread
//! each, pictures in all kinds of planes, samples of all kinds, and images
//! that are decoded one picture at a time.

use super::*;
use rustium_media::codecs::{self, Job, Made, Order, PicturePlan, SoundPlan, Work};
use rustium_media::avif;
use rustium_media::raw::{squeezed, turned, Codes, Layout, Raw, Weights};
use rustium_media::{Codec, Shape, Track};
use rustium_paint::Bitmap;
use std::sync::{Arc, Mutex};

/// A codec of a page and what it has told.
struct Running {
    work: Work,
    news: Arc<Mutex<Vec<Made>>>,
}
#[derive(Default)]
pub(crate) struct Codecs(HashMap<u32, Running>);

fn numbers(vm: &mut Vm, v: Value) -> Res<Vec<f64>> {
    let mut out = Vec::new();
    for v in vm.iter_collect(v)? {
        out.push(vm.to_number(v)?);
    }
    Ok(out)
}
/// The weights that a number stands for. Above 16 it also has whether colours
/// are those of BT.2020 or P3, and whether values are for PQ or HLG.
fn weights(n: f64) -> Weights {
    match n as u32 % 16 {
        2 => Weights::Bt601,
        3 => Weights::Bt2020,
        _ => Weights::Bt709,
    }
}
fn weights_number(w: Weights) -> f64 {
    match w {
        Weights::Bt709 => 1.0,
        Weights::Bt601 => 2.0,
        Weights::Bt2020 => 3.0,
    }
}

fn codes(n: f64) -> Codes {
    let n = n as u32 / 16;
    let primaries = [1, 9, 12, 2][(n & 3) as usize];
    let transfer = [13, 16, 18, 2][(n >> 2 & 3) as usize];
    if n == 0 { Codes::default() } else { Codes { primaries, transfer, matrix: 2 } }
}
/// What a picture is like, as `coded` in the boot code reads it: its format,
/// size, weights, whether all values are used, the codes and the planes.
fn told(vm: &mut Vm, r: &Raw) -> Res<Vec<Value>> {
    let mut l = vec![string(vm, r.layout.name().as_str())?];
    let c = r.codes;
    l.extend([r.size.0 as f64, r.size.1 as f64, weights_number(r.weights), r.full as u8 as f64, c.primaries as f64, c.transfer as f64, c.matrix as f64].map(Value::Num));
    l.extend(r.planes.iter().flat_map(|p| [Value::Num(p.0 as f64), Value::Num(p.1 as f64)]));
    Ok(l)
}

/// A picture as the boot code has it: its bytes, the format, and a list with
/// its size, the visible part, the weights, whether all values are used, and
/// then where each plane is.
type Part = (usize, usize, usize, usize);
fn raw(vm: &mut Vm, args: &[Value], at: usize) -> Res<Option<(Raw, Part)>> {
    let bytes = vm.view_bytes(arg(args, at)).unwrap_or_default();
    let format = text(vm, args, at + 1)?;
    let l = numbers(vm, arg(args, at + 2))?;
    let Some(layout) = Layout::new(&format).filter(|_| l.len() >= 10) else { return Ok(None) };
    let n = |i: usize| l[i] as usize;
    let planes = l[8..].chunks_exact(2).map(|p| (p[0] as usize, p[1] as usize)).collect();
    let r = Raw { layout, size: (n(0), n(1)), planes, bytes, weights: weights(l[6]), full: l[7] != 0.0, codes: codes(l[6]) };
    Ok(Some((r, (n(2), n(3), n(4), n(5)))))
}

#[derive(Clone, Copy)]
enum Sample {
    U8,
    S16,
    S32,
    F32,
}
fn sample_kind(name: &str) -> Option<(Sample, bool)> {
    let (name, planar) = name.strip_suffix("-planar").map_or((name, false), |n| (n, true));
    let k = match name {
        "u8" => Sample::U8,
        "s16" => Sample::S16,
        "s32" => Sample::S32,
        "f32" => Sample::F32,
        _ => return None,
    };
    Some((k, planar))
}
impl Sample {
    fn size(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::S16 => 2,
            _ => 4,
        }
    }
    fn read(self, b: &[u8]) -> f64 {
        match self {
            Sample::U8 => (b[0] as f64 - 128.0) / 128.0,
            Sample::S16 => i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0,
            Sample::S32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2147483648.0,
            Sample::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        }
    }
    /// Whole numbers lose what does not fit, and others are rounded.
    fn write(self, v: f64, whole: bool, to: &mut Vec<u8>) {
        let way = |v: f64| if whole { v.floor() } else { v.round() };
        match self {
            Sample::U8 => to.push(way(v * 128.0 + 128.0).clamp(0.0, 255.0) as u8),
            Sample::S16 => to.extend((way(v * 32768.0).clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
            Sample::S32 => to.extend((way(v * 2147483648.0).clamp(-2147483648.0, 2147483647.0) as i32).to_le_bytes()),
            Sample::F32 => to.extend((v as f32).to_le_bytes()),
        }
    }
}
/// One sample out of the bytes of them all.
fn at(bytes: &[u8], (kind, planar): (Sample, bool), channels: usize, frames: usize, channel: usize, frame: usize) -> f64 {
    let i = if planar { channel * frames + frame } else { frame * channels + channel };
    let n = kind.size();
    bytes.get(i * n..(i + 1) * n).map_or(0.0, |b| kind.read(b))
}

/// The pictures of a file, with milliseconds or -1 for each, how often they
/// are repeated, whether there can be several, and how they are turned.
type Taken = (Vec<(Raw, f64)>, Option<u32>, bool, u8);
fn pictures(bytes: Vec<u8>, kind: &str, track: u32) -> Option<Taken> {
    if avif::is(&bytes) {
        if avif::moves(&bytes) && (track == 1 || !avif::stays(&bytes)) {
            let (l, rounds) = avif::sequence(&bytes)?;
            return Some((l, rounds, true, 1));
        }
        let s = avif::still(&bytes)?;
        return Some((vec![(s.raw, -1.0)], Some(0), false, s.turned));
    }
    let small = keeps_few_colours(&bytes);
    let one = |b: &Bitmap| {
        let pixels = crate::fetcher::exact_pixels(b);
        let size = (b.width as usize, b.height as usize);
        let solid = pixels.iter().all(|p| p[3] == 255);
        match small.filter(|_| solid) {
            Some(full) => squeezed(&pixels, size, full),
            None => blue_first(&pixels, size, solid),
        }
    };
    if crate::moving::is_moving(&bytes) {
        let (l, rounds) = crate::moving::all(bytes)?;
        return Some((l.iter().map(|(b, ms)| (one(b), *ms)).collect(), rounds, true, 1));
    }
    let b = crate::fetcher::decode_image(&bytes, kind).filter(|b| b.vector.is_none())?;
    // What is turned already is turned back.
    let turned = b.turned.max(1);
    let b = if turned > 1 { b.unturned() } else { b };
    Some((vec![(one(&b), -1.0)], Some(0), false, turned))
}
fn blue_first(pixels: &[[u8; 4]], (w, h): (usize, usize), solid: bool) -> Raw {
    let bytes = pixels.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let layout = Layout { kind: rustium_media::raw::Kind::Rgb { blue_first: true }, bits: 8, alpha: !solid };
    Raw { layout, size: (w, h), planes: vec![(0, w * 4)], bytes, weights: Weights::Bt709, full: true, codes: Codes { primaries: 1, transfer: 13, matrix: 0 } }
}
/// Whether a file has only a quarter of the colours of each picture, and then
/// whether all values are used: photos do that, and WebP with losses.
fn keeps_few_colours(b: &[u8]) -> Option<bool> {
    if b.starts_with(b"RIFF") {
        return b.windows(4).take(4096).any(|w| w == b"VP8 ").then_some(false);
    }
    let mut at = if b.starts_with(&[0xff, 0xd8]) { 2 } else { return None };
    loop {
        let (kind, n) = (*b.get(at + 1)?, u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]) as usize);
        if matches!(kind, 0xc0..=0xc2) {
            let parts = b.get(at + 4..at + 2 + n)?;
            // Three parts, where the first has twice as many samples.
            return (*parts.get(5)? == 3 && *parts.get(7)? == 0x22 && *parts.get(10)? == 0x11 && *parts.get(13)? == 0x11).then_some(true);
        }
        at += 2 + n;
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Whether the name of a codec is known, and what kind it is: 1 for
        // pictures, 2 for sound; 0 if it cannot be decoded.
        M::Fn("codecKnown", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let known = codecs::named(&name).filter(|(c, _)| rustium_media::decodes(*c));
            Ok(Value::Num(known.map_or(0.0, |(c, _)| if matches!(c, Codec::H264 | Codec::H265 | Codec::Vp8 | Codec::Vp9 | Codec::Av1) { 1.0 } else { 2.0 })))
        }),
        // Whether something can be encoded: `(name, numbers)` as for
        // `codecSet`.
        M::Fn("codecMakes", 2, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let l = numbers(vm, arg(args, 1))?;
            let good = match job(&name, &l, Vec::new(), true) {
                Some(Job::Pictures(p)) => codecs::encodes_pictures(&p),
                Some(Job::Sound(p)) => codecs::encodes_sound(&p),
                _ => false,
            };
            Ok(Value::Bool(good))
        }),
        M::Fn("codecNew", 0, |vm, _, _| {
            js(vm).next_id += 1;
            let id = js(vm).next_id;
            let news: Arc<Mutex<Vec<Made>>> = Arc::default();
            let (own, tell) = (news.clone(), capture::teller(core(vm), id));
            let work = Work::new(move |made| {
                let mut l = own.lock().unwrap_or_else(|e| e.into_inner());
                // Told only the first time, as it waits to be fetched.
                let first = l.is_empty();
                l.extend(made);
                drop(l);
                if first {
                    tell();
                }
            });
            let Some(work) = work else { return Ok(Value::Null) };
            core(vm).codecs.0.insert(id, Running { work, news });
            Ok(Value::Num(id as f64))
        }),
        // `codecSet(id, encodes, name, config, numbers)`.
        M::Fn("codecSet", 5, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let makes = vm.truthy(arg(args, 1));
            let name = text(vm, args, 2)?;
            let config = vm.view_bytes(arg(args, 3)).unwrap_or_default();
            let l = numbers(vm, arg(args, 4))?;
            let Some(job) = job(&name, &l, config, makes) else { return Ok(Value::Bool(false)) };
            order(vm, id, Order::Job(job));
            Ok(Value::Bool(true))
        }),
        // `codecPut(id, bytes, time, duration or -1, key)`.
        M::Fn("codecPut", 5, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let data = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            let (time, duration) = (number(vm, args, 2)? as i64, number(vm, args, 3)?);
            let key = vm.truthy(arg(args, 4));
            order(vm, id, Order::Data { data, time, duration: (duration >= 0.0).then_some(duration as i64), key });
            Ok(Value::Undefined)
        }),
        // `codecPicture(id, width, height, time, duration, key, dense,
        // picture…)`.
        M::Fn("codecPicture", 10, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let size = (vm.to_uint32(arg(args, 1))?, vm.to_uint32(arg(args, 2))?);
            let (time, duration) = (number(vm, args, 3)? as i64, number(vm, args, 4)?);
            let key = vm.truthy(arg(args, 5));
            let dense = vm.truthy(arg(args, 6));
            let Some((planes, weights)) = raw(vm, args, 7)?.and_then(|(r, part)| r.encodable(part, size, dense)) else { return Ok(Value::Bool(false)) };
            order(vm, id, Order::Picture { planes, weights, time, duration: (duration >= 0.0).then_some(duration as i64), key });
            Ok(Value::Bool(true))
        }),
        // `codecSound(id, bytes, format, rate, channels, frames, time)`.
        M::Fn("codecSound", 7, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let bytes = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            let Some(kind) = sample_kind(&text(vm, args, 2)?) else { return Ok(Value::Undefined) };
            let (rate, channels, frames) = (vm.to_uint32(arg(args, 3))?, vm.to_uint32(arg(args, 4))? as usize, vm.to_uint32(arg(args, 5))? as usize);
            let time = number(vm, args, 6)? as i64;
            let all = (0..frames).flat_map(|f| (0..channels).map(move |c| (c, f)));
            let samples = all.map(|(c, f)| at(&bytes, kind, channels, frames, c, f) as f32).collect();
            order(vm, id, Order::Samples { samples, rate, channels: channels as u16, time });
            Ok(Value::Undefined)
        }),
        M::Fn("codecFlush", 2, |vm, _, args| {
            let (id, n) = (vm.to_uint32(arg(args, 0))?, vm.to_uint32(arg(args, 1))?);
            order(vm, id, Order::Flush(n));
            Ok(Value::Undefined)
        }),
        M::Fn("codecEnd", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            core(vm).codecs.0.remove(&id);
            Ok(Value::Undefined)
        }),
        // All that is new, each as a list that begins with what it is.
        M::Fn("codecTake", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let Some(r) = core(vm).codecs.0.get(&id) else { return Ok(Value::Null) };
            let news = std::mem::take(&mut *r.news.lock().unwrap_or_else(|e| e.into_inner()));
            let mut out = Vec::with_capacity(news.len());
            let num = |v: f64| Value::Num(v);
            let long = |d: Option<i64>| Value::Num(d.map_or(-1.0, |d| d as f64));
            for m in news {
                let l = match m {
                    Made::Taken => vec![num(0.0)],
                    Made::Picture { raw, time, duration } => {
                        let more = told(vm, &raw)?;
                        let bytes = Value::Obj(vm.new_buffer(raw.bytes));
                        let mut l = vec![num(1.0), bytes, num(time as f64), long(duration)];
                        l.extend(more);
                        l
                    }
                    Made::Sound { samples, rate, channels, time } => {
                        let bytes = Value::Obj(vm.new_buffer(samples.iter().flat_map(|s| s.to_le_bytes()).collect()));
                        vec![num(2.0), bytes, num(rate as f64), num(channels as f64), num(time as f64)]
                    }
                    Made::Piece { data, time, duration, key, layer, config, weights } => {
                        let bytes = Value::Obj(vm.new_buffer(data));
                        let config = config.map_or(Value::Null, |c| Value::Obj(vm.new_buffer(c)));
                        vec![num(3.0), bytes, num(time as f64), long(duration), Value::Bool(key), num(layer as f64), config, num(weights_number(weights))]
                    }
                    Made::Flushed(n) => vec![num(4.0), num(n as f64)],
                    Made::Failed(why) => vec![num(5.0), string(vm, why)?],
                };
                let l = Value::Obj(vm.new_array(l));
                vm.keep(l);
                out.push(l);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // The visible part of a picture in red, green, blue and alpha of a
        // colour space.
        M::Fn("frameColours", 4, |vm, _, args| {
            use rustium_paint::spaces;
            let pixels = raw(vm, args, 0)?.and_then(|(r, part)| r.rgba(part));
            let from = rustium_css::gradient::Space::Srgb;
            let change = spaces::Change::new(from, spaces::named(&super::text(vm, args, 3)?).unwrap_or(from));
            let turn = |[r, g, b, a]: [u8; 4]| {
                let [r, g, b, _] = change.pixel([r, g, b, 255]);
                [r, g, b, a]
            };
            Ok(pixels.map_or(Value::Null, |mut p| {
                if !change.is_none() {
                    p.iter_mut().for_each(|p| *p = turn(*p));
                }
                Value::Obj(vm.new_buffer(p.as_flattened().to_vec()))
            }))
        }),
        // The same as an `ImageBitmap`, after some quarters of a turn, a flip
        // and a change of its size: `(picture…, quarters, flip, width, height,
        // exact, clean)`.
        M::Fn("frameBitmap", 9, |vm, _, args| {
            let quarters = vm.to_uint32(arg(args, 3))?;
            let flip = vm.truthy(arg(args, 4));
            let (w, h) = (vm.to_uint32(arg(args, 5))?, vm.to_uint32(arg(args, 6))?);
            let (exact, clean) = (vm.truthy(arg(args, 7)), vm.truthy(arg(args, 8)));
            let Some((pixels, part)) = raw(vm, args, 0)?.and_then(|(r, part)| Some((r.rgba(part)?, part))) else { return Ok(Value::Null) };
            let (pixels, size) = turned(pixels, (part.2, part.3), quarters, flip);
            let mut b = Bitmap::from_rgba(size.0 as u32, size.1 as u32, pixels.as_flattened());
            if (w, h) != (b.width, b.height) && w > 0 && h > 0 {
                b = b.scaled(w, h);
                b.size = (w as f32, h as f32);
            } else if exact && pixels.iter().any(|p| p[3] < 255) {
                b.exact = Some(rustium_paint::Exact::Pixels(pixels.into()));
            }
            Ok(super::canvas::new_bitmap(vm, b, clean))
        }),
        // The pixels of anything that can be drawn: width, height, whether
        // scripts may see them, whether nothing shows through, and the bytes with
        // blue first.
        M::Fn("framePixels", 1, |vm, _, args| {
            let Some((b, clean)) = super::canvas::image_source(vm, arg(args, 0), false)? else { return Ok(Value::Null) };
            let b = if b.vector.is_some() { super::canvas::in_pixels(vm, b, arg(args, 0)) } else { b };
            let (w, h) = (b.width, b.height);
            let pixels = crate::fetcher::exact_pixels(&b);
            let solid = pixels.iter().all(|p| p[3] == 255);
            let bytes = Value::Obj(vm.new_buffer(if clean { pixels.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect() } else { Vec::new() }));
            Ok(Value::Obj(vm.new_array(vec![Value::Num(w as f64), Value::Num(h as f64), Value::Bool(clean), Value::Bool(solid), bytes])))
        }),
        // What a tap has heard since a frame: the next frame, the samples, the
        // rate and the channels.
        M::Fn("tapSamples", 2, |vm, _, args| {
            let (tap, mut at) = (vm.to_uint32(arg(args, 0))? as usize, number(vm, args, 1)?);
            let Some(t) = core(vm).audio.taps.get(tap).cloned() else { return Ok(Value::Null) };
            let t = t.lock().unwrap_or_else(|e| e.into_inner());
            if at == 0.0 {
                at = t.end() as f64;
            }
            let l = t.pull(&mut at, 2, 48000.0);
            drop(t);
            let bytes = Value::Obj(vm.new_buffer(l.iter().flat_map(|s| s.to_le_bytes()).collect()));
            Ok(Value::Obj(vm.new_array(vec![Value::Num(at), bytes, Value::Num(48000.0), Value::Num(2.0)])))
        }),
        // `tapPour(tap, bytes, format, rate, channels, frames)`.
        M::Fn("tapPour", 6, |vm, _, args| {
            let tap = vm.to_uint32(arg(args, 0))? as usize;
            let bytes = vm.view_bytes(arg(args, 1)).unwrap_or_default();
            let Some(kind) = sample_kind(&text(vm, args, 2)?) else { return Ok(Value::Undefined) };
            let (rate, channels, frames) = (number(vm, args, 3)?, vm.to_uint32(arg(args, 4))? as usize, vm.to_uint32(arg(args, 5))? as usize);
            let l: Vec<f32> = (0..frames).flat_map(|f| (0..channels).map(move |c| (c, f))).map(|(c, f)| at(&bytes, kind, channels, frames, c, f) as f32).collect();
            if let Some(t) = core(vm).audio.taps.get(tap).filter(|_| channels > 0) {
                t.lock().unwrap_or_else(|e| e.into_inner()).pour(&l, channels, rate);
            }
            Ok(Value::Undefined)
        }),
        // `samplesTurned(bytes, from, to, channels, frames, channel, first,
        // count)` gives samples of one channel, or of all if `to` is not
        // planar.
        M::Fn("samplesTurned", 8, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let (Some(from), Some(to)) = (sample_kind(&text(vm, args, 1)?), sample_kind(&text(vm, args, 2)?)) else { return Ok(Value::Null) };
            let mut n = [0usize; 5];
            for (i, n) in n.iter_mut().enumerate() {
                *n = vm.to_uint32(arg(args, i + 3))? as usize;
            }
            let [channels, frames, channel, first, count] = n;
            let mut out = Vec::with_capacity(count * to.0.size() * if to.1 { 1 } else { channels });
            for f in first..(first + count).min(frames) {
                for c in if to.1 { channel..channel + 1 } else { 0..channels } {
                    to.0.write(at(&bytes, from, channels, frames, c, f), !matches!(from.0, Sample::F32), &mut out);
                }
            }
            Ok(Value::Obj(vm.new_buffer(out)))
        }),
        // How many lists of pictures an image has, or 0 if not even the
        // beginning can be read.
        M::Fn("imageTracks", 1, |vm, _, args| {
            let b = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let n = if avif::is(&b) { 1 + (avif::moves(&b) && avif::stays(&b)) as u32 } else { crate::fetcher::image_head(&b).is_some() as u32 };
            Ok(Value::Num(n as f64))
        }),
        // The pictures of one of them: `[animated, rounds or -1, turned, then
        // for each its bytes, milliseconds and what `told` gives]`.
        M::Fn("imageParts", 3, |vm, _, args| {
            let bytes = vm.view_bytes(arg(args, 0)).unwrap_or_default();
            let kind = text(vm, args, 1)?;
            let track = vm.to_uint32(arg(args, 2))?;
            let Ok(Some((l, rounds, moving, turn))) = std::panic::catch_unwind(|| pictures(bytes, &kind, track)) else { return Ok(Value::Null) };
            let mut out = vec![Value::Bool(moving), Value::Num(rounds.map_or(-1.0, |n| n as f64)), Value::Num(turn as f64)];
            for (raw, ms) in l {
                let more = told(vm, &raw)?;
                let mut one = vec![Value::Obj(vm.new_buffer(raw.bytes)), Value::Num(ms)];
                one.extend(more);
                let one = Value::Obj(vm.new_array(one));
                vm.keep(one);
                out.push(one);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}

fn order(vm: &mut Vm, id: u32, o: Order) {
    if let Some(r) = core(vm).codecs.0.get(&id) {
        r.work.order(o);
    }
}

/// What a codec is to do. The numbers are, for decoders, the size and whether
/// pictures are to come at once, or the rate and channels; for encoders those
/// of the plans.
fn job(name: &str, l: &[f64], config: Vec<u8>, makes: bool) -> Option<Job> {
    let (codec, profile) = codecs::named(name)?;
    let config = if matches!(codec, Codec::Pcm(..)) && profile > 0 { vec![profile as u8] } else { config };
    let n = |i: usize| l.get(i).copied().unwrap_or(0.0);
    let u = |i: usize| n(i).clamp(0.0, u32::MAX as f64) as u32;
    let video = matches!(codec, Codec::H264 | Codec::H265 | Codec::Vp8 | Codec::Vp9 | Codec::Av1);
    if !makes {
        let shape = if video { Shape::Video { width: u(0), height: u(1) } } else { Shape::Audio { rate: u(0), channels: u(1) as u16 } };
        let config = known_form(codec, config, u(1));
        let track = Track { id: 1, codec, shape, config, turn: 0, aspect: 1.0 };
        return Some(Job::Decode { track, quick: video && n(2) != 0.0 });
    }
    Some(if video {
        Job::Pictures(PicturePlan {
            codec,
            size: (u(0), u(1)),
            bits: u(2),
            rate: if n(3) > 0.0 { n(3) } else { 30.0 },
            layers: u(4) as u8,
            start_codes: n(5) != 0.0,
            constant: n(6) != 0.0,
            realtime: n(7) != 0.0,
            profile,
        })
    } else {
        Job::Sound(SoundPlan {
            codec,
            rate: u(0),
            channels: u(1).min(255) as u16,
            bits: u(2),
            constant: n(3) != 0.0,
            frame: if n(4) > 0.0 { u(4) } else { 20_000 },
            complexity: if l.len() > 5 { n(5) as i32 } else { 9 },
            purpose: u(6) as u8,
            signal: u(7) as u8,
            quiet: n(8) != 0.0,
            repeats: n(9) != 0.0,
            loss: u(10).min(100) as u8,
        })
    })
}
/// Pages describe some codecs in another way than MP4 files, which is what
/// the decoders take.
fn known_form(c: Codec, config: Vec<u8>, channels: u32) -> Vec<u8> {
    match c {
        Codec::Opus => match config.get(8..19) {
            // The numbers of an `OpusHead` are the other way around.
            Some([_, ch, a, b, c, d, e, f, g, h, family]) if config.starts_with(b"OpusHead") => {
                [&[0, *ch, *b, *a, *f, *e, *d, *c, *h, *g, *family][..], &config[19..]].concat()
            }
            _ => vec![0, channels as u8, 0, 0, 0, 0, 0xbb, 0x80, 0, 0, 0],
        },
        Codec::Flac => match config.strip_prefix(b"fLaC") {
            // Only the first block, which is then also the last one.
            Some(rest) if rest.len() >= 38 => [&[rest[0] | 0x80], &rest[1..38]].concat(),
            _ => config,
        },
        _ => config,
    }
}
