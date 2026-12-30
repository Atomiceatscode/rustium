//! Decoders and sound output of Windows: Media Foundation transforms and
//! WASAPI. All calls into the system are in this file.

use crate::player::Decoded;
use crate::raw::{Codes, Layout, Raw, Weights};
use crate::{Codec, Packet, Shape, Track};
use rustium_paint::Bitmap;
use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;
use std::sync::Mutex;
use windows::core::{Result, GUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Multithread, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

#[path = "windows_make.rs"]
mod make;
pub use make::*;

/// What a thread needs while it uses the system.
pub struct Entered {
    com: bool,
    media: bool,
}
pub fn enter() -> Entered {
    // SAFETY: each successful call is paired with its opposite in `drop`.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        Entered { com, media: MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() }
    }
}
impl Drop for Entered {
    fn drop(&mut self) {
        // SAFETY: see `enter`.
        unsafe {
            if self.media {
                let _ = MFShutdown();
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

fn subtype(c: Codec) -> Option<GUID> {
    Some(match c {
        Codec::H264 => MFVideoFormat_H264,
        Codec::H265 => MFVideoFormat_HEVC,
        Codec::Vp8 => MFVideoFormat_VP80,
        Codec::Vp9 => MFVideoFormat_VP90,
        Codec::Av1 => MFVideoFormat_AV1,
        Codec::Aac => MFAudioFormat_AAC,
        Codec::Mp3 => MFAudioFormat_MP3,
        Codec::Opus => MFAudioFormat_Opus,
        Codec::Flac => MFAudioFormat_FLAC,
        Codec::Vorbis | Codec::Pcm(..) => return None,
    })
}
fn is_video(c: Codec) -> bool {
    matches!(c, Codec::H264 | Codec::H265 | Codec::Vp8 | Codec::Vp9 | Codec::Av1)
}

/// The decoders for a codec, best first.
fn find(c: Codec) -> Vec<IMFActivate> {
    transforms(c, if is_video(c) { MFT_CATEGORY_VIDEO_DECODER } else { MFT_CATEGORY_AUDIO_DECODER }, false)
}
/// What is there of a kind that takes a codec, or that makes it.
#[allow(non_snake_case)]
fn transforms(c: Codec, category: GUID, makes: bool) -> Vec<IMFActivate> {
    let Some(guidSubtype) = subtype(c) else { return Vec::new() };
    let guidMajorType = if is_video(c) { MFMediaType_Video } else { MFMediaType_Audio };
    let info = MFT_REGISTER_TYPE_INFO { guidMajorType, guidSubtype };
    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    let (mut list, mut n) = (std::ptr::null_mut(), 0);
    let mut out = Vec::new();
    // SAFETY: the system hands over an array of `n` pointers, each of which
    // is taken once, and which is freed afterwards.
    unsafe {
        let (from, to) = if makes { (None, Some(&info as *const _)) } else { (Some(&info as *const _), None) };
        if MFTEnumEx(category, flags, from, to, &mut list, &mut n).is_ok() && !list.is_null() {
            out.extend((0..n as usize).filter_map(|i| list.add(i).read()));
            CoTaskMemFree(Some(list as *const _));
        }
    }
    out
}

/// Whether there is a decoder. Looking takes a while, so it is remembered.
pub fn decodes(c: Codec) -> bool {
    static KNOWN: Mutex<Option<HashMap<Codec, bool>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_default();
    *known.entry(c).or_insert_with(|| {
        let look = move || {
            let _system = enter();
            !find(c).is_empty()
        };
        // The thread of the page may have joined COM in another way.
        matches!(c, Codec::Pcm(..) | Codec::Vorbis | Codec::Av1) || std::thread::spawn(look).join().unwrap_or(false)
    })
}

pub struct Decoder(Inner);
enum Inner {
    Samples(Track),
    Vorbis(Box<crate::vorbis::Decoder>),
    Transform(Transform),
    Av1(crate::av1::Decoder),
    Avc(Box<crate::avc::Decoder>),
}
impl Decoder {
    /// One that is not of the system, for the codecs that have one.
    pub fn own(t: &Track, quick: bool) -> Option<Decoder> {
        if t.codec == Codec::H264 && crate::avc::Decoder::suits(t) {
            return crate::avc::Decoder::new(t, avc_units(&t.config)).map(|d| Decoder(Inner::Avc(Box::new(d))));
        }
        (t.codec == Codec::Av1).then(|| crate::av1::Decoder::new(t, quick).map(|d| Decoder(Inner::Av1(d))))?
    }
    /// One whose pictures come as they are, and at once if `quick`.
    pub fn raw(t: &Track, quick: bool) -> Option<Decoder> {
        let own = Decoder::own(t, true).or_else(|| {
            let made = find(t.codec).iter().filter(|_| is_video(t.codec)).find_map(|a| Transform::new(a, t, quick).ok());
            made.map(|t| Decoder(Inner::Transform(t)))
        });
        let mut d = own.or_else(|| Decoder::new(t))?;
        match &mut d.0 {
            Inner::Av1(d) => d.raw = true,
            Inner::Avc(d) => d.raw = true,
            Inner::Transform(t) => t.raw = true,
            _ => {}
        }
        Some(d)
    }
    pub fn new(t: &Track) -> Option<Decoder> {
        if let Codec::Pcm(..) = t.codec {
            return Some(Decoder(Inner::Samples(t.clone())));
        }
        if t.codec == Codec::Vorbis {
            return crate::vorbis::Decoder::new(t).map(|d| Decoder(Inner::Vorbis(Box::new(d))));
        }
        if t.codec == Codec::Av1 {
            // That of the system takes only 8 bits with a quarter of the
            // colours, and keeps small ones to itself.
            let plain = t.config.get(2).is_none_or(|b| b & 0x6c == 0x0c);
            if !plain || matches!(t.shape, Shape::Video { width, height } if width * height <= 640 * 480) {
                return Decoder::own(t, false);
            }
        }
        if let Some(d) = Decoder::own(t, false).filter(|d| matches!(d.0, Inner::Avc(_))) {
            return Some(d);
        }
        let made = find(t.codec).iter().find_map(|a| Transform::new(a, t, false).ok());
        made.map(|t| Decoder(Inner::Transform(t))).or_else(|| Decoder::own(t, false))
    }
    pub fn push(&mut self, p: &Packet, out: &mut Vec<Decoded>) {
        match &mut self.0 {
            Inner::Samples(t) => out.extend(crate::plain::decode(t, p)),
            Inner::Vorbis(d) => out.extend(d.push(p)),
            Inner::Av1(d) => drop(d.push(p, out)),
            Inner::Avc(d) => drop(d.push(p, out)),
            // A bad packet is left out; the next key frame helps.
            Inner::Transform(t) => drop(t.push(p, out)),
        }
    }
    /// The same as `push`, but says whether that worked.
    pub fn try_push(&mut self, p: &Packet, out: &mut Vec<Decoded>) -> bool {
        match &mut self.0 {
            Inner::Transform(t) => t.push(p, out).is_ok(),
            Inner::Av1(d) => d.push(p, out),
            Inner::Avc(d) => d.push(p, out),
            _ => {
                self.push(p, out);
                true
            }
        }
    }
    pub fn drain(&mut self) -> Vec<Decoded> {
        let mut out = Vec::new();
        if let Inner::Av1(d) = &mut self.0 {
            return d.drain();
        }
        if let Inner::Avc(d) = &mut self.0 {
            return d.drain();
        }
        if let Inner::Transform(t) = &mut self.0 {
            // SAFETY: a message without a parameter.
            let _ = unsafe { t.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
            let _ = t.pull(&mut out);
        }
        out
    }
    pub fn flush(&mut self) {
        if let Inner::Vorbis(d) = &mut self.0 {
            d.flush();
        }
        if let Inner::Av1(d) = &mut self.0 {
            d.flush();
        }
        if let Inner::Avc(d) = &mut self.0 {
            d.flush();
        }
        if let Inner::Transform(t) = &mut self.0 {
            // SAFETY: a message without a parameter.
            let _ = unsafe { t.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        }
    }
}

/// The graphics card, for the decoders of the system that can use it.
struct Card(IMFDXGIDeviceManager);
// SAFETY: the manager is made for being used by many threads, and the device
// behind it is told that it will be.
unsafe impl Send for Card {}
unsafe impl Sync for Card {}
/// Nothing if there is no card that can do it, or if nobody may use it.
fn card() -> Option<&'static Card> {
    static CARD: std::sync::OnceLock<Option<Card>> = std::sync::OnceLock::new();
    let make = || {
        if std::env::var("RUSTIUM_GPU").is_ok_and(|v| v == "off") {
            return None;
        }
        // SAFETY: plain calls on objects that live long enough. The card is
        // kept for good, and so the system has to stay started as well.
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE).ok()?;
            let mut device = None;
            let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, Default::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, None).ok()?;
            let device = device?;
            let _ = windows::core::Interface::cast::<ID3D11Multithread>(&device).ok()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager).ok()?;
            let manager = manager?;
            manager.ResetDevice(&device, token).ok()?;
            Some(Card(manager))
        }
    };
    CARD.get_or_init(make).as_ref()
}
/// How many pixels a picture has for which it is worth asking the card.
const WORTH: u32 = 320 * 240;

struct Transform {
    mft: IMFTransform,
    codec: Codec,
    video: bool,
    /// For H.264 and H.265: how many bytes tell the length of a unit, and
    /// the parameter sets that go before key frames.
    units: Option<(usize, Vec<u8>)>,
    /// Whether pictures stay as they come.
    raw: bool,
    /// Whether each picture has to come out at once.
    quick: bool,
    output: Output,
    /// What it was made from, while the graphics card has yet to show that it
    /// can do it.
    trial: Option<(IMFActivate, Track)>,
}
#[derive(Clone, Copy, Default)]
struct Output {
    /// The size of the picture in memory, and the part to show.
    width: usize,
    height: usize,
    stride: usize,
    crop: (usize, usize, usize, usize),
    matrix: Matrix,
    weights: (Option<Weights>, bool),
    /// Which red, green and blue are meant.
    codes: Codes,
    /// Weights and primaries by the stream itself, where the system cannot
    /// tell what was not said from what was.
    said: Option<(Weights, u8, bool)>,
    rate: u32,
    channels: u16,
    float: bool,
}

impl Transform {
    fn new(a: &IMFActivate, t: &Track, quick: bool) -> Result<Transform> {
        // Cards have stopped taking VP8, and some take less than others.
        let large = matches!(t.shape, Shape::Video { width, height } if width * height > WORTH);
        if !quick && large && t.codec != Codec::Vp8 && card().is_some() {
            if let Ok(d) = Transform::with(a, t, quick, true) {
                return Ok(d);
            }
            // SAFETY: what it had made is gone. The next one is to be new.
            let _ = unsafe { a.ShutdownObject() };
        }
        Transform::with(a, t, quick, false)
    }
    fn with(a: &IMFActivate, t: &Track, quick: bool, asked: bool) -> Result<Transform> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let video = is_video(t.codec);
            if quick && video {
                // It only listens to this before it knows what comes.
                if let Ok(a) = mft.GetAttributes() {
                    let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
                }
                if let Ok(c) = windows::core::Interface::cast::<ICodecAPI>(&mft) {
                    let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &1u32.into());
                }
            }
            let mut trial = None;
            if let Some(c) = card().filter(|_| asked) {
                let aware = mft.GetAttributes().and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE)).is_ok_and(|v| v != 0);
                let p = windows::core::Interface::as_raw(&c.0) as usize;
                if aware && mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, p).is_ok() {
                    trial = Some((a.clone(), t.clone()));
                }
            }
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, if video { &MFMediaType_Video } else { &MFMediaType_Audio })?;
            input.SetGUID(&MF_MT_SUBTYPE, &subtype(t.codec).unwrap_or_default())?;
            match t.shape {
                Shape::Video { width, height } => {
                    input.SetUINT64(&MF_MT_FRAME_SIZE, (width as u64) << 32 | height as u64)?;
                    input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32)?;
                }
                Shape::Audio { rate, channels } => {
                    input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
                }
            }
            match t.codec {
                Codec::Aac => {
                    // HEAACWAVEINFO: raw frames, any profile, then the configuration.
                    let mut data = vec![0u8, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                    data.extend_from_slice(&t.config);
                    input.SetBlob(&MF_MT_USER_DATA, &data)?;
                    input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                    input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                }
                Codec::Opus => input.SetBlob(&MF_MT_USER_DATA, &opus_head(&t.config))?,
                Codec::Flac if !t.config.is_empty() => input.SetBlob(&MF_MT_USER_DATA, &t.config)?,
                _ => {}
            }
            mft.SetInputType(0, &input, 0)?;
            let units = match t.codec {
                Codec::H264 => avc_units(&t.config),
                Codec::H265 => hevc_units(&t.config),
                _ => None,
            };
            let mut out = Transform { mft, codec: t.codec, video, units, raw: false, quick, output: Output::default(), trial };
            out.choose_output()?;
            let _ = out.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = out.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            Ok(out)
        }
    }

    fn choose_output(&mut self) -> Result<()> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let mut found: Option<(IMFMediaType, GUID)> = None;
            for i in 0.. {
                let Ok(t) = self.mft.GetOutputAvailableType(0, i) else { break };
                let kind = t.GetGUID(&MF_MT_SUBTYPE)?;
                if kind == if self.video { MFVideoFormat_NV12 } else { MFAudioFormat_Float } {
                    found = Some((t, kind));
                    break;
                }
                let plain = !self.video && kind == MFAudioFormat_PCM && t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16) == 16;
                if plain && found.is_none() {
                    found = Some((t, kind));
                }
            }
            let (t, kind) = found.ok_or(windows::core::Error::from(MF_E_NO_MORE_TYPES))?;
            self.mft.SetOutputType(0, &t, 0)?;
            let o = &mut self.output;
            if !self.video {
                (o.rate, o.channels) = (t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?, t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as u16);
                o.float = kind == MFAudioFormat_Float;
                return Ok(());
            }
            o.pictures(&t)
        }
    }

    fn push(&mut self, p: &Packet, out: &mut Vec<Decoded>) -> Result<()> {
        let before = out.len();
        let r = self.push_one(p, out);
        if out.len() > before {
            self.trial = None;
        } else if let Some((a, t)) = self.trial.take_if(|_| r.is_err()) {
            // SAFETY: the one that failed is not used any more.
            let _ = unsafe { a.ShutdownObject() };
            let raw = self.raw;
            *self = Transform::with(&a, &t, self.quick, false)?;
            self.raw = raw;
            return self.push_one(p, out);
        }
        r
    }
    fn push_one(&mut self, p: &Packet, out: &mut Vec<Decoded>) -> Result<()> {
        if p.key && matches!(self.codec, Codec::Vp8 | Codec::Vp9) {
            let now = if self.codec == Codec::Vp9 { vp9_colours(&p.data) } else { None };
            self.output.said = Some(now.unwrap_or(if self.output.crop.3 >= 720 { (Weights::Bt709, 1, false) } else { (Weights::Bt601, 6, false) }));
            self.output.believe();
        }
        let sample = match &self.units {
            Some((n, sets)) => {
                let mut b = start_codes(&p.data, *n, if p.key { sets } else { &[] });
                if self.quick {
                    b.extend_from_slice(self.end());
                }
                sample(&b, p.pts, p.duration, p.key)?
            }
            None if self.quick && !self.end().is_empty() => sample(&[&p.data, self.end()].concat(), p.pts, p.duration, p.key)?,
            None => sample(&p.data, p.pts, p.duration, p.key)?,
        };
        for _ in 0..3 {
            // SAFETY: the sample was just made and has one buffer.
            match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
                Err(e) if e.code() == MF_E_NOTACCEPTING => self.pull(out)?,
                r => {
                    r?;
                    break;
                }
            }
        }
        self.pull(out)
    }

    /// What says that a picture is over, for which the decoder would wait
    /// until the next one comes.
    fn end(&self) -> &'static [u8] {
        match self.codec {
            Codec::H264 => &[0, 0, 0, 1, 9, 0xf0],
            _ => &[],
        }
    }

    /// Takes everything that is ready.
    fn pull(&mut self, out: &mut Vec<Decoded>) -> Result<()> {
        loop {
            match process(&self.mft) {
                Ok(s) => out.extend(s.and_then(|s| self.unpack(&s).ok()).flatten()),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                Err(e) => return Err(e),
            }
        }
    }

    fn unpack(&self, s: &IMFSample) -> Result<Option<Decoded>> {
        // SAFETY: the bytes are only used while the buffer is locked.
        unsafe {
            let pts = s.GetSampleTime()? as f64 / 1e7;
            let duration = s.GetSampleDuration().unwrap_or(0) as f64 / 1e7;
            let buffer = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut p, None, Some(&mut n))?;
            let bytes = if p.is_null() { &[][..] } else { std::slice::from_raw_parts(p, n as usize) };
            let o = &self.output;
            let r = if self.raw && self.video {
                tight(bytes, o).map(|raw| Decoded::Raw { pts, raw })
            } else if self.video {
                picture(bytes, o).map(|bitmap| Decoded::Video { pts, duration, bitmap })
            } else {
                let samples: Vec<f32> = match o.float {
                    true => bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect(),
                    false => bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect(),
                };
                (!samples.is_empty()).then_some(Decoded::Audio { pts, rate: o.rate, channels: o.channels, samples })
            };
            let _ = buffer.Unlock();
            Ok(r)
        }
    }
}
impl Output {
    /// Goes by what the stream says of its colours.
    fn believe(&mut self) {
        if let Some((w, primaries, full)) = self.said {
            self.matrix = Matrix::new(w, full);
            self.weights = (Some(w), full);
            self.codes = Codes { primaries, ..Codes::default() };
        }
    }
    /// Reads how pictures lie in memory.
    fn pictures(&mut self, t: &IMFMediaType) -> Result<()> {
        let o = self;
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            (o.width, o.height) = ((size >> 32) as usize, size as u32 as usize);
            o.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(o.width, |s| (s as i32).unsigned_abs() as usize).max(o.width);
            o.crop = (0, 0, o.width, o.height);
            // MFVideoArea: two fixed-point offsets, then the size.
            let mut area = [0u8; 16];
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).is_ok() {
                let short = |i: usize| i16::from_le_bytes([area[i], area[i + 1]]).max(0) as usize;
                let long = |i: usize| i32::from_le_bytes([area[i], area[i + 1], area[i + 2], area[i + 3]]).max(0) as usize;
                let (x, y, w, h) = (short(2), short(6), long(8), long(12));
                if w > 0 && h > 0 && x + w <= o.width && y + h <= o.height {
                    o.crop = (x, y, w, h);
                }
            }
            let weights = match t.GetUINT32(&MF_MT_YUV_MATRIX).map(|m| MFVideoTransferMatrix(m as i32)) {
                Ok(m) if m == MFVideoTransferMatrix_BT709 => Some(Weights::Bt709),
                Ok(m) if m == MFVideoTransferMatrix_BT601 => Some(Weights::Bt601),
                Ok(m) if m.0 == 4 || m.0 == 5 => Some(Weights::Bt2020),
                _ => None,
            };
            let hd = match t.GetUINT32(&MF_MT_YUV_MATRIX).map(|m| MFVideoTransferMatrix(m as i32)) {
                Ok(m) if m == MFVideoTransferMatrix_BT709 => true,
                Ok(m) if m == MFVideoTransferMatrix_BT601 => false,
                _ => o.crop.3 >= 720,
            };
            let full = t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).is_ok_and(|r| r == MFNominalRange_0_255.0 as u32);
            o.matrix = Matrix::new(if hd { Weights::Bt709 } else { Weights::Bt601 }, full);
            // The kinds that differ from those of sRGB. Old television is
            // what small pictures are taken for if nothing else is said.
            let primaries = match t.GetUINT32(&MF_MT_VIDEO_PRIMARIES) {
                Ok(2) => 1,
                Ok(4) => 5,
                Ok(5 | 6) => 6,
                Ok(9) => 9,
                _ if hd => 2,
                _ => 6,
            };
            o.codes = Codes { primaries, ..Codes::default() };
            o.believe();
            o.weights = (weights, full);
            Ok(())
        }
    }
}

/// Takes the next thing out of a transform.
fn process(mft: &IMFTransform) -> Result<Option<IMFSample>> {
    // SAFETY: the output has a sample with room for what was asked, unless
    // the transform makes its own; both are released once.
    unsafe {
        let info = mft.GetOutputStreamInfo(0)?;
        let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
        let sample = if own { None } else { Some(empty(info.cbSize)?) };
        let mut data = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(sample), ..Default::default() }];
        let mut status = 0;
        let r = mft.ProcessOutput(0, &mut data, &mut status);
        let sample = ManuallyDrop::take(&mut data[0].pSample);
        drop(ManuallyDrop::take(&mut data[0].pEvents));
        r.map(|()| sample)
    }
}

fn empty(size: u32) -> Result<IMFSample> {
    // SAFETY: plain calls on objects that live long enough.
    unsafe {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&MFCreateMemoryBuffer(size.max(1))?)?;
        Ok(sample)
    }
}
fn sample(data: &[u8], time: f64, duration: f64, key: bool) -> Result<IMFSample> {
    // SAFETY: the buffer has room for `data`, and is unlocked before use.
    unsafe {
        let sample = empty(data.len() as u32)?;
        let buffer = sample.GetBufferByIndex(0)?;
        let mut to = std::ptr::null_mut();
        buffer.Lock(&mut to, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        sample.SetSampleTime((time * 1e7).round() as i64)?;
        sample.SetSampleDuration((duration * 1e7).round() as i64)?;
        if key {
            sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        Ok(sample)
    }
}

/// Turns the contents of a `dOps` box into an `OpusHead` (RFC 7845 §5.1),
/// whose numbers are the other way around.
fn opus_head(c: &[u8]) -> Vec<u8> {
    let mut out = b"OpusHead\x01".to_vec();
    if let [_, channels, a, b, c, d, e, f, g, h, rest @ ..] = c {
        out.extend([channels, b, a, f, e, d, c, h, g]);
        out.extend_from_slice(rest);
    }
    out
}

/// Reads the parameter sets out of an `avcC` box (ISO/IEC 14496-15 §5.3.3).
fn avc_units(c: &[u8]) -> Option<(usize, Vec<u8>)> {
    let size = (*c.get(4)? & 3) as usize + 1;
    let mut out = Vec::new();
    let mut at = 5;
    for mask in [0x1f, 0xff] {
        let n = *c.get(at)? & mask;
        at += 1;
        for _ in 0..n {
            at = unit(c, at, &mut out)?;
        }
    }
    Some((size, out))
}
/// The same for an `hvcC` box (§8.3.3).
fn hevc_units(c: &[u8]) -> Option<(usize, Vec<u8>)> {
    let size = (*c.get(21)? & 3) as usize + 1;
    let mut out = Vec::new();
    let mut at = 23;
    for _ in 0..*c.get(22)? {
        let n = u16::from_be_bytes([*c.get(at + 1)?, *c.get(at + 2)?]);
        at += 3;
        for _ in 0..n {
            at = unit(c, at, &mut out)?;
        }
    }
    Some((size, out))
}
/// Copies one unit behind its length, with a start code. Returns its end.
fn unit(c: &[u8], at: usize, out: &mut Vec<u8>) -> Option<usize> {
    let end = at + 2 + u16::from_be_bytes([*c.get(at)?, *c.get(at + 1)?]) as usize;
    out.extend([0, 0, 0, 1]);
    out.extend(c.get(at + 2..end)?);
    Some(end)
}
/// What a key picture in VP9 says of its colours, if anything.
fn vp9_colours(b: &[u8]) -> Option<(Weights, u8, bool)> {
    let mut at = 0;
    let mut bits = |n: usize| {
        let mut v = 0u32;
        for _ in 0..n {
            v = v << 1 | (*b.get(at / 8)? >> (7 - at % 8) & 1) as u32;
            at += 1;
        }
        Some(v)
    };
    let (mark, low, high) = (bits(2)?, bits(1)?, bits(1)?);
    let profile = high * 2 + low;
    if profile == 3 {
        bits(1)?;
    }
    // Nothing that was there before, a key picture, and its mark.
    if (mark, bits(2)?) != (2, 0) || bits(2).is_none() || bits(24)? != 0x498342 {
        return None;
    }
    if profile >= 2 {
        bits(1)?;
    }
    let (weights, primaries) = match bits(3)? {
        1 | 3 | 4 => (Weights::Bt601, 6),
        2 => (Weights::Bt709, 1),
        5 => (Weights::Bt2020, 9),
        _ => return None,
    };
    Some((weights, primaries, bits(1)? == 1))
}

/// Replaces the lengths in front of units by start codes.
pub(crate) fn start_codes(mut b: &[u8], n: usize, sets: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + sets.len() + 16);
    out.extend_from_slice(sets);
    while b.len() > n {
        let len = b[..n].iter().fold(0usize, |a, &v| a << 8 | v as usize);
        let end = n.saturating_add(len).min(b.len());
        out.extend([0, 0, 0, 1]);
        out.extend_from_slice(&b[n..end]);
        b = &b[end..];
    }
    out
}

/// From YUV to RGB, in 1/8192.
#[derive(Clone, Copy, Default)]
struct Matrix {
    black: i32,
    y: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}
impl Matrix {
    fn new(weights: Weights, full: bool) -> Matrix {
        let (kr, kb) = weights.of();
        let kg = 1.0 - kr - kb;
        let (y, c) = if full { (1.0, 1.0) } else { (255.0 / 219.0, 255.0 / 224.0) };
        let fix = |v: f64| (v * 8192.0).round() as i32;
        Matrix {
            black: if full { 0 } else { 16 },
            y: fix(y),
            rv: fix(2.0 * (1.0 - kr) * c),
            gu: fix(2.0 * (1.0 - kb) * kb / kg * c),
            gv: fix(2.0 * (1.0 - kr) * kr / kg * c),
            bu: fix(2.0 * (1.0 - kb) * c),
        }
    }
}

/// The part of a picture in NV12 that is to be shown, without gaps.
fn tight(b: &[u8], o: &Output) -> Option<Raw> {
    let (x0, y0, w, h) = o.crop;
    let rows = (b.len() * 2 / 3 / o.stride.max(1)).max(o.height);
    let (luma, chroma) = b.split_at_checked(o.stride * rows).or_else(|| b.split_at_checked(o.stride * o.height))?;
    let cw = w.next_multiple_of(2);
    let mut bytes = Vec::with_capacity(w * h + cw * h.div_ceil(2));
    for y in y0..y0 + h {
        bytes.extend_from_slice(luma.get(y * o.stride + x0..)?.get(..w)?);
    }
    for y in y0 / 2..y0 / 2 + h.div_ceil(2) {
        bytes.extend_from_slice(chroma.get(y * o.stride + (x0 & !1)..)?.get(..cw)?);
    }
    let weights = o.weights.0.unwrap_or(if h >= 720 { Weights::Bt709 } else { Weights::Bt601 });
    Some(Raw { layout: Layout::new("NV12")?, size: (w, h), planes: vec![(0, w), (w * h, cw)], bytes, weights, full: o.weights.1, codes: o.codes })
}

/// Does as much of a row as goes in pieces of eight pixels, and gives how much
/// that was. The numbers are those of `picture`.
#[cfg(target_arch = "x86_64")]
fn eight_by_eight(row: &mut [[u8; 4]], bright: &[u8], colour: &[u8], m: &Matrix) -> usize {
    use std::arch::x86_64::*;
    let n = row.len().min(bright.len()).min(colour.len()) & !7;
    // SAFETY: each round reads eight bytes of both and writes eight pixels,
    // for which there is room up to `n`. All processors of the kind have this.
    unsafe {
        let two = |a: i32, b: i32| _mm_set1_epi32((b as u32).wrapping_shl(16) as i32 | a & 0xffff);
        let (zero, black, half) = (_mm_setzero_si128(), _mm_set1_epi16(m.black as i16), _mm_set1_epi16(128));
        let (round, full) = (_mm_set1_epi32(4096), _mm_set1_epi8(-1));
        let (y, r, g, b) = (two(m.y, 0), two(0, m.rv), two(-m.gu, -m.gv), two(m.bu, 0));
        for i in (0..n).step_by(8) {
            let l = _mm_sub_epi16(_mm_unpacklo_epi8(_mm_loadl_epi64(bright.as_ptr().add(i).cast()), zero), black);
            let l = (_mm_madd_epi16(_mm_unpacklo_epi16(l, zero), y), _mm_madd_epi16(_mm_unpackhi_epi16(l, zero), y));
            let uv = _mm_sub_epi16(_mm_unpacklo_epi8(_mm_loadl_epi64(colour.as_ptr().add(i).cast()), zero), half);
            // One colour is for two pixels.
            let part = |by: __m128i| {
                let c = _mm_add_epi32(_mm_madd_epi16(uv, by), round);
                let (a, b) = (_mm_add_epi32(l.0, _mm_unpacklo_epi32(c, c)), _mm_add_epi32(l.1, _mm_unpackhi_epi32(c, c)));
                let c = _mm_packs_epi32(_mm_srai_epi32::<13>(a), _mm_srai_epi32::<13>(b));
                _mm_packus_epi16(c, c)
            };
            let (rg, ba) = (_mm_unpacklo_epi8(part(r), part(g)), _mm_unpacklo_epi8(part(b), full));
            let to: *mut __m128i = row.as_mut_ptr().add(i).cast();
            _mm_storeu_si128(to, _mm_unpacklo_epi16(rg, ba));
            _mm_storeu_si128(to.add(1), _mm_unpackhi_epi16(rg, ba));
        }
    }
    n
}
#[cfg(not(target_arch = "x86_64"))]
fn eight_by_eight(_: &mut [[u8; 4]], _: &[u8], _: &[u8], _: &Matrix) -> usize {
    0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rows_are_the_same_in_pieces() {
        // The first pixels go in pieces, and a row of six never does.
        for (w, full) in [(Weights::Bt709, false), (Weights::Bt601, true), (Weights::Bt2020, false)] {
            let o = |width| Output { width, height: 2, stride: 8, crop: (0, 0, width, 2), matrix: Matrix::new(w, full), ..Output::default() };
            for seed in 0..5000u32 {
                let b: Vec<u8> = (0..24u32).map(|i| ((seed * 24 + i).wrapping_mul(2654435761) >> 13) as u8).collect();
                let (a, c) = (picture(&b, &o(8)).unwrap(), picture(&b, &o(6)).unwrap());
                for y in 0..2 {
                    assert_eq!(a.pixels[y * 8..][..6], c.pixels[y * 6..][..6]);
                }
            }
        }
    }
}

/// Turns a picture in NV12 into one that can be drawn.
fn picture(b: &[u8], o: &Output) -> Option<Bitmap> {
    let (x0, y0, w, h) = o.crop;
    if w == 0 || h == 0 {
        return None;
    }
    // The rows of colour follow all rows of brightness, padded ones too.
    let rows = (b.len() * 2 / 3 / o.stride).max(o.height);
    let (luma, chroma) = b.split_at_checked(o.stride * rows).or_else(|| b.split_at_checked(o.stride * o.height))?;
    if luma.len() < o.stride * (y0 + h) || chroma.len() < o.stride * ((y0 + h).div_ceil(2) - 1) + o.width {
        return None;
    }
    let m = o.matrix;
    let plain = o.codes.plain();
    let mut pixels = vec![[0u8; 4]; w * h];
    let convert = |first: usize, part: &mut [[u8; 4]]| {
        for (i, row) in part.chunks_exact_mut(w).enumerate() {
            let y = y0 + first + i;
            let bright = &luma[y * o.stride + x0..][..w];
            let colour = &chroma[y / 2 * o.stride + (x0 & !1)..];
            let done = eight_by_eight(row, bright, colour, &m);
            for (px, (ys, uv)) in row[done..].chunks_mut(2).zip(bright[done..].chunks(2).zip(colour[done..].chunks_exact(2))) {
                let (u, v) = (uv[0] as i32 - 128, uv[1] as i32 - 128);
                let (r, g, b) = (m.rv * v + 4096, 4096 - m.gu * u - m.gv * v, m.bu * u + 4096);
                for (p, y) in px.iter_mut().zip(ys) {
                    let l = (*y as i32 - m.black) * m.y;
                    let c = |v: i32| ((l + v) >> 13).clamp(0, 255) as u8;
                    *p = [c(r), c(g), c(b), 255];
                }
            }
            if let Some(p) = &plain {
                p.apply(row);
            }
        }
    };
    // Large pictures are shared out between a few threads.
    let parts = if w * h > 3_000_000 { 4 } else { 1 };
    let each = h.div_ceil(parts).next_multiple_of(2);
    std::thread::scope(|s| {
        let mut rest = pixels.chunks_mut(each * w).enumerate();
        let own = rest.next();
        for (i, part) in rest {
            let convert = &convert;
            s.spawn(move || convert(i * each, part));
        }
        if let Some((_, part)) = own {
            convert(0, part);
        }
    });
    Some(Bitmap { width: w as u32, height: h as u32, size: (w as f32, h as f32), pixels, vector: None, turned: 0, exact: None, wide: None })
}

/// The default device for sound.
pub struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    /// How many frames the device holds at most.
    room: u32,
    rate: u32,
    /// Of what is played; the device gets two.
    channels: usize,
    running: bool,
    /// How far between two frames the next one is, if the speed is changed.
    phase: f64,
    /// How much is queued in the device, in seconds.
    pub queue: f64,
}

impl Speaker {
    pub fn open(rate: u32, channels: u16) -> Option<Speaker> {
        Speaker::try_open(rate, channels as usize).ok()
    }
    fn try_open(rate: u32, channels: usize) -> Result<Speaker> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let client: IAudioClient = all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            // Two channels of floating point.
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
            let render = client.GetService()?;
            let room = client.GetBufferSize()?;
            Ok(Speaker { client, render, room, rate, channels: channels.max(1), running: false, phase: 0.0, queue: 0.08 })
        }
    }

    /// Falls silent; `forget` also drops what was queued.
    pub fn stop(&mut self, forget: bool) {
        // SAFETY: plain calls.
        unsafe {
            if self.running {
                let _ = self.client.Stop();
                self.running = false;
            }
            if forget {
                let _ = self.client.Reset();
            }
        }
    }

    /// Seconds that are still to be heard.
    pub fn queued(&self) -> f64 {
        // SAFETY: a plain call.
        unsafe { self.client.GetCurrentPadding() }.unwrap_or(0) as f64 / self.rate as f64
    }

    /// Queues samples from the front of `from`, after some silence. Returns
    /// how many it has taken.
    pub fn play(&mut self, from: &mut VecDeque<f32>, volume: f32, speed: f64, silence: f64) -> usize {
        self.try_play(from, volume, speed, silence).unwrap_or(0)
    }
    fn try_play(&mut self, from: &mut VecDeque<f32>, volume: f32, speed: f64, silence: f64) -> Result<usize> {
        let per = self.channels;
        // SAFETY: the device gives room for `n` frames of two samples each,
        // which are all written before they are handed back.
        unsafe {
            let queued = self.client.GetCurrentPadding()?;
            let want = ((self.queue * self.rate as f64) as u32).min(self.room).saturating_sub(queued) as usize;
            let quiet = if silence > 0.01 { ((silence * self.rate as f64) as usize).min(want) } else { 0 };
            let there = ((from.len() / per) as f64 / speed) as usize;
            let n = (quiet + there).min(want);
            if n > 0 {
                let to = self.render.GetBuffer(n as u32)? as *mut f32;
                std::ptr::write_bytes(to, 0, n * 2);
                let to = std::slice::from_raw_parts_mut(to, n * 2);
                let mut at = 0;
                for pair in to.chunks_exact_mut(2).skip(quiet) {
                    let (l, r) = mix(from, at * per, per);
                    (pair[0], pair[1]) = (l * volume, r * volume);
                    self.phase += speed;
                    at += self.phase as usize;
                    self.phase = self.phase.fract();
                }
                self.render.ReleaseBuffer(n as u32, 0)?;
                let used = (at * per).min(from.len());
                from.drain(..used);
                self.start()?;
                return Ok(used);
            }
            self.start()?;
            Ok(0)
        }
    }
    fn start(&mut self) -> Result<()> {
        if !self.running {
            // SAFETY: a plain call.
            unsafe { self.client.Start()? };
            self.running = true;
        }
        Ok(())
    }
}

/// One frame of any number of channels as two.
fn mix(from: &VecDeque<f32>, at: usize, channels: usize) -> (f32, f32) {
    let s = |i: usize| from.get(at + i).copied().unwrap_or(0.0);
    match channels {
        1 => (s(0), s(0)),
        2 => (s(0), s(1)),
        // Left, right, centre, then the ones behind.
        3 => ((s(0) + 0.7 * s(2)) * 0.6, (s(1) + 0.7 * s(2)) * 0.6),
        4 => ((s(0) + 0.7 * s(2)) * 0.6, (s(1) + 0.7 * s(3)) * 0.6),
        _ => {
            let back = if channels >= 6 { 4 } else { 3 };
            ((s(0) + 0.7 * (s(2) + s(back))) * 0.42, (s(1) + 0.7 * (s(2) + s(back + 1))) * 0.42)
        }
    }
}
