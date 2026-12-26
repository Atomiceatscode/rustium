//! What Windows makes and picks up: encoders, microphones and cameras.

use super::*;

/// Whether there is an encoder.
pub fn encodes(c: Codec) -> bool {
    static KNOWN: Mutex<Option<HashMap<Codec, bool>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    *known.get_or_insert_default().entry(c).or_insert_with(|| {
        let look = move || {
            let _system = enter();
            !encoders(c).is_empty()
        };
        std::thread::spawn(look).join().unwrap_or(false)
    })
}
fn encoders(c: Codec) -> Vec<IMFActivate> {
    let category = if is_video(c) { MFT_CATEGORY_VIDEO_ENCODER } else { MFT_CATEGORY_AUDIO_ENCODER };
    transforms(c, category, true)
}

pub struct Encoded {
    pub time: f64,
    pub data: Vec<u8>,
}

/// Compresses pictures in NV12 to H.264, or samples of 16 bits to AAC.
pub struct Encoder {
    mft: IMFTransform,
    out: IMFMediaType,
    codec: Option<ICodecAPI>,
}
impl Encoder {
    pub fn video(size: (u32, u32), bits: u32) -> Option<Encoder> {
        Encoder::pictures(size, bits, 30, 66, false, (Weights::Bt709, false))
    }
    /// The same with a frame rate, a profile and always the same number of
    /// bits if wanted.
    pub fn pictures(size: (u32, u32), bits: u32, rate: u32, profile: u32, constant: bool, colours: (Weights, bool)) -> Option<Encoder> {
        encoders(Codec::H264).iter().find_map(|a| Encoder::try_video(a, size, bits, rate, profile, constant, colours).ok())
    }
    /// Has some pictures be ones that others do not refer to: with 2 layers
    /// every other one. Whether it can do that.
    pub fn layers(&mut self, n: u8) -> bool {
        // SAFETY: a plain call.
        self.codec.as_ref().is_some_and(|c| unsafe { c.SetValue(&CODECAPI_AVEncVideoTemporalLayerCount, &(n as u32).into()) }.is_ok())
    }
    fn try_video(a: &IMFActivate, size: (u32, u32), bits: u32, rate: u32, profile: u32, constant: bool, colours: (Weights, bool)) -> Result<Encoder> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let codec = windows::core::Interface::cast::<ICodecAPI>(&mft).ok();
            if let Some(c) = &codec {
                // Each picture comes out at once then.
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &true.into());
                let mode = if constant { eAVEncCommonRateControlMode_CBR } else { eAVEncCommonRateControlMode_UnconstrainedVBR };
                let _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &(mode.0 as u32).into());
            }
            let set = |t: &IMFMediaType| -> Result<()> {
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, (size.0 as u64) << 32 | size.1 as u64)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, (rate as u64) << 32 | 1)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                let old = colours.0 == Weights::Bt601;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, if old { MFVideoPrimaries_SMPTE170M.0 } else { MFVideoPrimaries_BT709.0 } as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, if colours.1 { MFVideoTransFunc_sRGB.0 } else { MFVideoTransFunc_709.0 } as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, if old { MFVideoTransferMatrix_BT601.0 } else { MFVideoTransferMatrix_BT709.0 } as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            };
            let out = MFCreateMediaType()?;
            set(&out)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
            // The baseline profile (66) has no frames out of order.
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
            mft.SetOutputType(0, &out, 0)?;
            let input = MFCreateMediaType()?;
            set(&input)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            mft.SetInputType(0, &input, 0)?;
            Encoder { mft, out, codec }.begun()
        }
    }
    pub fn audio(rate: u32, channels: u16, bits: u32) -> Option<Encoder> {
        encoders(Codec::Aac).iter().find_map(|a| Encoder::try_audio(a, rate, channels, bits).ok())
    }
    fn try_audio(a: &IMFActivate, rate: u32, channels: u16, bits: u32) -> Result<Encoder> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let set = |t: &IMFMediaType, kind: &GUID| -> Result<()> {
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, kind)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            };
            let input = MFCreateMediaType()?;
            set(&input, &MFAudioFormat_PCM)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels as u32 * 2)?;
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels as u32 * 2)?;
            mft.SetInputType(0, &input, 0)?;
            let out = MFCreateMediaType()?;
            set(&out, &MFAudioFormat_AAC)?;
            // It knows four rates only.
            let bytes = [12000, 16000, 20000, 24000].into_iter().min_by_key(|b: &u32| (b * 8).abs_diff(bits)).unwrap_or(16000);
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
            mft.SetOutputType(0, &out, 0)?;
            Encoder { mft, out, codec: None }.begun()
        }
    }
    fn begun(self) -> Result<Encoder> {
        // SAFETY: messages without parameters.
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(self)
    }
    /// What a decoder of AAC has to know.
    pub fn config(&self) -> Vec<u8> {
        // SAFETY: plain calls on objects that live long enough.
        let of = |t: &IMFMediaType| unsafe {
            let mut b = vec![0u8; t.GetBlobSize(&MF_MT_USER_DATA).ok()? as usize];
            t.GetBlob(&MF_MT_USER_DATA, &mut b, None).ok()?;
            // Behind the rest of HEAACWAVEINFO.
            b.get(12..).map(|b| b.to_vec())
        };
        // SAFETY: as above.
        let now = unsafe { self.mft.GetOutputCurrentType(0) };
        now.ok().as_ref().and_then(of).or_else(|| of(&self.out)).unwrap_or_default()
    }

    /// Gives it something to compress. Nothing comes back if that fails.
    pub fn push(&mut self, data: &[u8], time: f64, duration: f64, key: bool) -> Option<Vec<Encoded>> {
        if let Some(c) = self.codec.as_ref().filter(|_| key) {
            // SAFETY: a plain call.
            let _ = unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into()) };
        }
        let s = sample(data, time, duration, false).ok()?;
        let mut out = Vec::new();
        // SAFETY: the sample was just made and has one buffer.
        match unsafe { self.mft.ProcessInput(0, &s, 0) } {
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.pull(&mut out).ok()?;
                // SAFETY: as above.
                unsafe { self.mft.ProcessInput(0, &s, 0) }.ok()?;
            }
            r => r.ok()?,
        }
        self.pull(&mut out).ok()?;
        Some(out)
    }
    pub fn drain(&mut self) -> Vec<Encoded> {
        let mut out = Vec::new();
        // SAFETY: a message without a parameter.
        let _ = unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
        let _ = self.pull(&mut out);
        out
    }
    fn pull(&mut self, out: &mut Vec<Encoded>) -> Result<()> {
        loop {
            match process(&self.mft) {
                Ok(Some(s)) => out.push(Encoded { time: time_of(&s), data: bytes_of(&s)? }),
                Ok(None) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
}
fn time_of(s: &IMFSample) -> f64 {
    // SAFETY: a plain call.
    unsafe { s.GetSampleTime() }.unwrap_or(0) as f64 / 1e7
}
fn bytes_of(s: &IMFSample) -> Result<Vec<u8>> {
    // SAFETY: the bytes are copied while the buffer is locked.
    unsafe {
        let buffer = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut p, None, Some(&mut n))?;
        let out = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n as usize).to_vec() };
        buffer.Unlock()?;
        Ok(out)
    }
}

/// The microphones or cameras: what identifies them, and what they are called.
pub fn devices(video: bool) -> Vec<(String, String)> {
    let look = move || {
        let _system = enter();
        sources(video).iter().map(|a| (text(a, id_of(video)), text(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME))).collect()
    };
    std::thread::spawn(look).join().unwrap_or_default()
}
fn id_of(video: bool) -> &'static GUID {
    if video { &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK } else { &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_ENDPOINT_ID }
}
fn sources(video: bool) -> Vec<IMFActivate> {
    // SAFETY: the system hands over an array of `n` pointers, each of which
    // is taken once, and which is freed afterwards.
    unsafe {
        let mut wanted = None;
        let kind = if video { &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID } else { &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_AUDCAP_GUID };
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        let mut out = Vec::new();
        if MFCreateAttributes(&mut wanted, 1).is_err() {
            return out;
        }
        let Some(wanted) = wanted else { return out };
        if wanted.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, kind).is_ok() && MFEnumDeviceSources(&wanted, &mut list, &mut n).is_ok() && !list.is_null() {
            out.extend((0..n as usize).filter_map(|i| list.add(i).read()));
            CoTaskMemFree(Some(list as *const _));
        }
        out
    }
}
fn text(a: &IMFActivate, name: &GUID) -> String {
    // SAFETY: the text has room for its length and a zero.
    unsafe {
        let Ok(n) = a.GetStringLength(name) else { return String::new() };
        let mut b = vec![0u16; n as usize + 1];
        if a.GetString(name, &mut b, None).is_err() {
            return String::new();
        }
        String::from_utf16_lossy(&b[..n as usize])
    }
}

/// Picks up sound, as two channels at 48000 samples a second.
pub struct Microphone {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}
impl Microphone {
    /// Has to be used on the thread that opened it.
    pub fn open(id: &str) -> Option<Microphone> {
        Microphone::try_open(id).ok()
    }
    fn try_open(id: &str) -> Result<Microphone> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = if id.is_empty() { all.GetDefaultAudioEndpoint(eCapture, eConsole)? } else { all.GetDevice(&windows::core::HSTRING::from(id))? };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Microphone { client, capture })
        }
    }
    /// What has come since the last time. Nothing at all once it is gone.
    pub fn read(&mut self) -> Option<Vec<f32>> {
        let mut out = Vec::new();
        // SAFETY: the samples are copied before they are given back.
        unsafe {
            while self.capture.GetNextPacketSize().ok()? > 0 {
                let (mut p, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut p, &mut n, &mut flags, None, None).ok()?;
                let n2 = n as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null() {
                    out.resize(out.len() + n2, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(p as *const f32, n2));
                }
                self.capture.ReleaseBuffer(n).ok()?;
            }
        }
        Some(out)
    }
}
impl Drop for Microphone {
    fn drop(&mut self) {
        // SAFETY: a plain call.
        let _ = unsafe { self.client.Stop() };
    }
}

/// Takes pictures.
pub struct Camera {
    source: IMFMediaSource,
    reader: IMFSourceReader,
    output: Output,
}
const PICTURES: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
impl Camera {
    /// Opens a camera, or the first one, with about this size and rate. Has
    /// to be used on the thread that opened it.
    pub fn open(id: &str, size: (u32, u32), rate: f64) -> Option<Camera> {
        let list = sources(true);
        let a = list.iter().find(|a| id.is_empty() || text(a, id_of(true)) == id)?;
        Camera::try_open(a, size, rate).ok()
    }
    fn try_open(a: &IMFActivate, size: (u32, u32), rate: f64) -> Result<Camera> {
        // SAFETY: plain calls on objects that live long enough.
        unsafe {
            let source: IMFMediaSource = a.ActivateObject()?;
            let mut wants = None;
            MFCreateAttributes(&mut wants, 1)?;
            if let Some(w) = &wants {
                w.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromMediaSource(&source, wants.as_ref())?;
            let mut best: Option<(f64, IMFMediaType)> = None;
            for i in 0.. {
                let Ok(t) = reader.GetNativeMediaType(PICTURES, i) else { break };
                let (s, r) = (t.GetUINT64(&MF_MT_FRAME_SIZE)?, t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(30 << 32 | 1));
                let r = (r >> 32) as f64 / (r as u32).max(1) as f64;
                let off = ((s >> 32) as f64 / size.0.max(1) as f64).ln().abs() + (s as u32 as f64 / size.1.max(1) as f64).ln().abs();
                let off = off + (r.max(1.0) / rate.max(1.0)).ln().abs() / 2.0;
                if best.as_ref().is_none_or(|b| off < b.0 - 1e-6) {
                    best = Some((off, t));
                }
            }
            if let Some((_, t)) = best {
                reader.SetCurrentMediaType(PICTURES, None, &t)?;
            }
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(PICTURES, None, &t)?;
            let mut output = Output::default();
            output.pictures(&reader.GetCurrentMediaType(PICTURES)?)?;
            Ok(Camera { source, reader, output })
        }
    }
    /// Waits for the next picture. Nothing at all once the camera is gone.
    pub fn read(&mut self) -> Option<Option<Bitmap>> {
        let (mut flags, mut s) = (0, None);
        // SAFETY: the places for the answers live through the call.
        unsafe { self.reader.ReadSample(PICTURES, 0, None, Some(&mut flags), None, Some(&mut s)) }.ok()?;
        let gone = MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0;
        if flags & gone as u32 != 0 {
            return None;
        }
        Some(s.and_then(|s| bytes_of(&s).ok()).and_then(|b| picture(&b, &self.output)))
    }
}
impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: a plain call; the light of the camera goes out.
        let _ = unsafe { self.source.Shutdown() };
    }
}

/// Asks the user a question, and waits for the answer.
pub fn ask(question: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let text = windows::core::HSTRING::from(question);
    // SAFETY: the texts live through the call.
    unsafe { MessageBoxW(None, &text, windows::core::w!("Rustium"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND | MB_TOPMOST | MB_DEFBUTTON2) == IDYES }
}

/// What is on the main screen, with the pointer, made to fit a size.
pub fn screen(size: (u32, u32)) -> Option<Bitmap> {
    use windows::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};
    let (w, h) = (size.0 as i32, size.1 as i32);
    let mut pixels = vec![[0u8; 4]; size.0 as usize * size.1 as usize];
    // SAFETY: all that is made is given back, and `pixels` has room for all
    // lines of four bytes a pixel.
    let good = unsafe {
        let from = GetDC(None);
        let to = CreateCompatibleDC(Some(from));
        let map = CreateCompatibleBitmap(from, w, h);
        let old = SelectObject(to, map.into());
        let whole = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        SetStretchBltMode(to, HALFTONE);
        let mut good = StretchBlt(to, 0, 0, w, h, Some(from), 0, 0, whole.0, whole.1, SRCCOPY).as_bool();
        let mut pointer = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if GetCursorInfo(&mut pointer).is_ok() && pointer.flags == CURSOR_SHOWING && !pointer.hCursor.is_invalid() {
            let at = |v: i32, of: i32, all: i32| (v as i64 * of as i64 / all.max(1) as i64) as i32;
            let _ = DrawIcon(to, at(pointer.ptScreenPos.x, w, whole.0), at(pointer.ptScreenPos.y, h, whole.1), pointer.hCursor.into());
        }
        SelectObject(to, old);
        let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut info = BITMAPINFO { bmiHeader: head, ..Default::default() };
        good &= GetDIBits(to, map, 0, size.1, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS) == h;
        let _ = DeleteObject(map.into());
        let _ = DeleteDC(to);
        ReleaseDC(None, from);
        good
    };
    for p in &mut pixels {
        *p = [p[2], p[1], p[0], 255];
    }
    good.then(|| Bitmap { width: size.0, height: size.1, size: (size.0 as f32, size.1 as f32), pixels, vector: None, turned: 0, exact: None, wide: None })
}
