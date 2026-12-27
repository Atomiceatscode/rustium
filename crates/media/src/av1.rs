//! AV1: the decoder of the crate `rav1d` for everything that the one of the
//! system does not take or holds back, and an encoder with `rav1e`.

use crate::player::Decoded;
use crate::raw::{Codes, Kind, Layout, Raw, Weights};
use crate::{Packet, Planes, Track};
use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{Dav1dContext, Dav1dSettings};
use rav1d::include::dav1d::headers::{DAV1D_PIXEL_LAYOUT_I400, DAV1D_PIXEL_LAYOUT_I420, DAV1D_PIXEL_LAYOUT_I422};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib as d;
use rustium_paint::Bitmap;
use std::mem::MaybeUninit;
use std::ptr::NonNull;

pub struct Decoder {
    ctx: Option<Dav1dContext>,
    /// Parts of the configuration that go before the first piece.
    head: Vec<u8>,
    /// Whether pictures stay as they come.
    pub raw: bool,
}
impl Decoder {
    /// With `quick` each picture comes out at once, which leaves less to do at
    /// the same time.
    pub fn new(t: &Track, quick: bool) -> Option<Decoder> {
        let mut ctx = None;
        // SAFETY: the settings are written before they are read, and both
        // pointers live through the calls.
        let good = unsafe {
            let mut s = MaybeUninit::<Dav1dSettings>::uninit();
            d::dav1d_default_settings(NonNull::new(s.as_mut_ptr())?);
            let mut s = s.assume_init();
            s.n_threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8)) as _;
            s.max_frame_delay = if quick { 1 } else { 0 };
            // Two options of pointers, which are nothing then: it says nothing.
            std::ptr::write_bytes(&mut s.logger, 0, 1);
            d::dav1d_open(Some(NonNull::from(&mut ctx)), Some(NonNull::from(&mut s))).0 == 0
        };
        good.then(|| Decoder { ctx, head: t.config.get(4..).unwrap_or_default().to_vec(), raw: false })
    }
    /// Takes one piece. Whether it could be read.
    pub fn push(&mut self, p: &Packet, out: &mut Vec<Decoded>) -> bool {
        let bytes = [&std::mem::take(&mut self.head)[..], &p.data].concat();
        self.put(&bytes, (p.pts * 1e6).round() as i64, (p.duration * 1e6).round() as i64, |m| out.push(m))
    }
    fn put(&mut self, bytes: &[u8], time: i64, duration: i64, mut out: impl FnMut(Decoded)) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let mut data = Dav1dData::default();
        // SAFETY: the memory is as long as asked for, and what the decoder
        // does not take is given back.
        unsafe {
            let to = d::dav1d_data_create(Some(NonNull::from(&mut data)), bytes.len());
            if to.is_null() {
                return false;
            }
            to.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            (data.m.timestamp, data.m.duration) = (time, duration);
            let mut stuck = 0;
            while data.sz > 0 {
                let before = data.sz;
                let r = d::dav1d_send_data(self.ctx, Some(NonNull::from(&mut data))).0;
                if r != 0 && r != -(AGAIN as i32) {
                    d::dav1d_data_unref(Some(NonNull::from(&mut data)));
                    return false;
                }
                stuck = if data.sz == before { stuck + 1 } else { 0 };
                if !self.take(&mut out) || stuck > 64 {
                    d::dav1d_data_unref(Some(NonNull::from(&mut data)));
                    return false;
                }
            }
        }
        self.take(&mut out)
    }
    /// Takes all pictures that are ready. Whether there was no error.
    fn take(&mut self, out: &mut impl FnMut(Decoded)) -> bool {
        loop {
            let mut p = Dav1dPicture::default();
            // SAFETY: the picture is given back once its bytes were copied.
            let r = unsafe { d::dav1d_get_picture(self.ctx, Some(NonNull::from(&mut p))).0 };
            if r != 0 {
                return r == -(AGAIN as i32);
            }
            let (pts, duration) = (p.m.timestamp as f64 / 1e6, p.m.duration as f64 / 1e6);
            // SAFETY: as above.
            let raw = unsafe {
                let raw = copied(&p);
                d::dav1d_picture_unref(Some(NonNull::from(&mut p)));
                raw
            };
            let Some(raw) = raw else { return false };
            if self.raw {
                out(Decoded::Raw { pts, raw });
            } else if let Some(px) = raw.rgba((0, 0, raw.size.0, raw.size.1)) {
                out(Decoded::Video { pts, duration, bitmap: Bitmap::from_rgba(raw.size.0 as u32, raw.size.1 as u32, px.as_flattened()) });
            }
        }
    }
    pub fn drain(&mut self) -> Vec<Decoded> {
        let mut out = Vec::new();
        self.take(&mut |m| out.push(m));
        out
    }
    pub fn flush(&mut self) {
        if let Some(c) = self.ctx {
            // SAFETY: it is open until `drop`.
            unsafe { d::dav1d_flush(c) };
        }
    }
}
/// What it says when it wants something else first.
#[cfg(windows)]
const AGAIN: u8 = 11;
#[cfg(target_os = "linux")]
const AGAIN: u8 = 11;
#[cfg(not(any(windows, target_os = "linux")))]
const AGAIN: u8 = 35;
impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: nothing uses it afterwards.
        unsafe { d::dav1d_close(Some(NonNull::from(&mut self.ctx))) };
    }
}

/// # Safety
/// It must be a picture that the decoder gave.
unsafe fn copied(p: &Dav1dPicture) -> Option<Raw> {
    let (w, h) = (usize::try_from(p.p.w).ok()?, usize::try_from(p.p.h).ok()?);
    let bits = p.p.bpc as u8;
    let wide = if bits > 8 { 2 } else { 1 };
    let mono = p.p.layout == DAV1D_PIXEL_LAYOUT_I400;
    let (sx, sy) = if mono || p.p.layout == DAV1D_PIXEL_LAYOUT_I420 { (1, 1) } else { (u8::from(p.p.layout == DAV1D_PIXEL_LAYOUT_I422), 0) };
    let (mut planes, mut bytes) = (Vec::new(), Vec::new());
    for i in 0..3 {
        let (pw, ph) = if i == 0 { (w, h) } else { (w.div_ceil(1 << sx), h.div_ceil(1 << sy)) };
        planes.push((bytes.len(), pw * wide));
        if mono && i > 0 {
            let half = (1u16 << (bits - 1)).to_le_bytes();
            bytes.extend((0..pw * ph).flat_map(|_| &half[..wide]));
            continue;
        }
        let (from, stride) = (p.data[i]?.as_ptr() as *const u8, p.stride[i.min(1)]);
        for y in 0..ph {
            // SAFETY: each row has as many samples as the picture is wide.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(from.offset(y as isize * stride as isize), pw * wide) });
        }
    }
    // SAFETY: it belongs to the picture.
    let head = unsafe { p.seq_hdr?.as_ref() };
    let codes = Codes { primaries: head.pri as u8, transfer: head.trc as u8, matrix: head.mtrx as u8 };
    let raw = Raw { layout: Layout { kind: Kind::Planar(sx, sy), bits, alpha: false }, size: (w, h), planes, bytes, weights: Weights::Bt709, full: head.color_range != 0, codes: Codes::default() };
    Some(raw.with_codes(codes))
}

/// The first picture in some pieces.
pub fn one(bytes: &[u8]) -> Option<Raw> {
    let t = Track { id: 0, codec: crate::Codec::Av1, shape: crate::Shape::Video { width: 0, height: 0 }, config: Vec::new(), turn: 0, aspect: 1.0 };
    let mut d = Decoder::new(&t, true)?;
    d.raw = true;
    let mut found = None;
    let mut keep = |m| {
        if let Decoded::Raw { raw, .. } = m {
            found.get_or_insert(raw);
        }
    };
    let good = d.put(bytes, 0, 0, &mut keep);
    d.take(&mut keep);
    found.filter(|_| good)
}

pub struct Encoder {
    ctx: rav1e::Context<u8>,
    dense: bool,
}
pub struct Piece {
    pub data: Vec<u8>,
    pub key: bool,
}
impl Encoder {
    /// With `dense` colours are kept for each pixel.
    pub fn new((w, h): (u32, u32), bits: u32, fps: u32, constant: bool, dense: bool, weights: Weights, srgb: bool) -> Option<Encoder> {
        use rav1e::prelude::*;
        let mut c = EncoderConfig::with_speed_preset(10);
        (c.width, c.height) = (w as usize, h as usize);
        c.time_base = Rational { num: 1, den: fps as u64 };
        c.chroma_sampling = if dense { ChromaSampling::Cs444 } else { ChromaSampling::Cs420 };
        c.low_latency = true;
        c.speed_settings.scene_detection_mode = SceneDetectionSpeed::None;
        c.speed_settings.rdo_lookahead_frames = 1;
        c.set_key_frame_interval(0, 0);
        c.bitrate = bits.min(i32::MAX as u32) as i32;
        if constant {
            c.reservoir_frame_delay = Some((fps as i32).max(12));
        }
        c.color_description = Some(ColorDescription {
            color_primaries: if weights == Weights::Bt601 { ColorPrimaries::BT601 } else { ColorPrimaries::BT709 },
            transfer_characteristics: if srgb { TransferCharacteristics::SRGB } else if weights == Weights::Bt601 { TransferCharacteristics::BT601 } else { TransferCharacteristics::BT709 },
            matrix_coefficients: if weights == Weights::Bt601 { MatrixCoefficients::BT601 } else { MatrixCoefficients::BT709 },
        });
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
        c.tiles = if w * h > 640 * 480 { threads } else { 0 };
        let ctx = Config::new().with_encoder_config(c).with_threads(threads).new_context().ok()?;
        Some(Encoder { ctx, dense })
    }
    pub fn push(&mut self, p: &Planes, key: bool) -> Option<Vec<Piece>> {
        use rav1e::prelude::*;
        let mut f = self.ctx.new_frame();
        let w = p.size.0 as usize;
        let cw = if self.dense { w } else { w.div_ceil(2) };
        for (to, (from, stride)) in f.planes.iter_mut().zip([(&p.y, w), (&p.u, cw), (&p.v, cw)]) {
            to.copy_from_raw_u8(from, stride, 1);
        }
        let how = FrameParameters { frame_type_override: if key { FrameTypeOverride::Key } else { FrameTypeOverride::No }, opaque: None, t35_metadata: Box::new([]) };
        self.ctx.send_frame((f, how)).ok()?;
        self.take()
    }
    fn take(&mut self) -> Option<Vec<Piece>> {
        use rav1e::prelude::*;
        let mut out = Vec::new();
        loop {
            match self.ctx.receive_packet() {
                Ok(p) => out.push(Piece { key: p.frame_type == FrameType::KEY, data: p.data }),
                Err(EncoderStatus::Encoded) => {}
                Err(EncoderStatus::NeedMoreData | EncoderStatus::LimitReached) => return Some(out),
                Err(_) => return None,
            }
        }
    }
    pub fn drain(&mut self) -> Vec<Piece> {
        self.ctx.flush();
        self.take().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Codec, Shape};
    use std::sync::Arc;

    #[test]
    fn what_goes_in_comes_out() {
        for dense in [false, true] {
            let n = if dense { 64 * 48 } else { 32 * 24 };
            let p = Planes { size: (64, 48), y: vec![100; 64 * 48], u: vec![90; n], v: vec![200; n], srgb: false };
            let mut e = Encoder::new((64, 48), 500_000, 30, false, dense, Weights::Bt709, false).unwrap();
            let mut pieces = Vec::new();
            for i in 0..5 {
                pieces.extend(e.push(&p, i == 0).unwrap());
            }
            pieces.extend(e.drain());
            assert_eq!(pieces.iter().map(|p| p.key).collect::<Vec<_>>(), [true, false, false, false, false]);
            let t = Arc::new(Track { id: 1, codec: Codec::Av1, shape: Shape::Video { width: 64, height: 48 }, config: Vec::new(), turn: 0, aspect: 1.0 });
            let mut d = Decoder::new(&t, true).unwrap();
            d.raw = true;
            for (i, p) in pieces.into_iter().enumerate() {
                let mut out = Vec::new();
                assert!(d.push(&Packet { track: t.clone(), dts: 0.0, pts: i as f64, duration: 1.0, key: p.key, lock: None, alpha: None, data: p.data.into() }, &mut out));
                let [Decoded::Raw { pts, raw }] = &out[..] else { panic!("{}", out.len()) };
                assert_eq!((*pts, raw.size, raw.layout.bits), (i as f64, (64, 48), 8));
                assert!(raw.bytes[0].abs_diff(100) < 4 && raw.bytes[raw.planes[2].0].abs_diff(200) < 6);
            }
            let bad = Packet { track: t.clone(), dts: 0.0, pts: 0.0, duration: 1.0, key: true, lock: None, alpha: None, data: vec![0x12, 0, 0x0a, 1, 0xff, 0x32, 9, 1].into() };
            assert!(!d.push(&bad, &mut Vec::new()));
        }
    }
}
