//! H.264 for pictures that the decoder of the system finds too small, as in
//! the tiny videos that pages try out what they may play with. Those are
//! decoded by OpenH264.

use crate::player::Decoded;
use crate::raw::{Codes, Layout, Raw, Weights};
use crate::{Packet, Shape, Track};
use openh264::decoder::{DecodeOptions, DecodedYUV, Flush};
use openh264::formats::YUVSource;
use rustium_paint::Bitmap;

pub struct Decoder {
    inner: openh264::decoder::Decoder,
    /// How many bytes tell the length of a unit, and what goes before key
    /// pictures.
    units: Option<(usize, Vec<u8>)>,
    config: Vec<u8>,
    colours: Option<(Codes, bool)>,
    /// When the pictures inside are shown, in any order.
    times: Vec<(f64, f64)>,
    pub raw: bool,
}
impl Decoder {
    /// Whether a track is for this one.
    pub fn suits(t: &Track) -> bool {
        matches!(t.shape, Shape::Video { width, height } if width < 48 || height < 48)
    }
    pub fn new(t: &Track, units: Option<(usize, Vec<u8>)>) -> Option<Decoder> {
        let inner = openh264::decoder::Decoder::new().ok()?;
        Some(Decoder { inner, units, config: t.config.clone(), colours: None, times: Vec::new(), raw: false })
    }
    /// Takes one piece. Whether it could be read.
    pub fn push(&mut self, p: &Packet, out: &mut Vec<Decoded>) -> bool {
        if p.key {
            self.colours = crate::sps::colours(&self.config, &p.data);
        }
        let whole;
        let data = match &self.units {
            Some((n, sets)) => {
                whole = crate::system::start_codes(&p.data, *n, if p.key { sets } else { &[] });
                &whole[..]
            }
            None => &p.data[..],
        };
        self.times.push((p.pts, p.duration));
        let options = DecodeOptions::new().flush_after_decode(Flush::NoFlush);
        match self.inner.decode_with_options(data, options) {
            Ok(Some(y)) => {
                let raw = copied(&y, self.colours);
                self.give(raw, out);
                true
            }
            Ok(None) => true,
            Err(_) => {
                self.times.pop();
                false
            }
        }
    }
    /// Pictures come out in the order in which they are shown.
    fn give(&mut self, raw: Option<Raw>, out: &mut Vec<Decoded>) {
        let first = (0..self.times.len()).min_by(|a, b| self.times[*a].0.total_cmp(&self.times[*b].0));
        let Some((pts, duration)) = first.map(|i| self.times.swap_remove(i)) else { return };
        let Some(raw) = raw else { return };
        if self.raw {
            out.push(Decoded::Raw { pts, raw });
        } else if let Some(px) = raw.rgba((0, 0, raw.size.0, raw.size.1)) {
            out.push(Decoded::Video { pts, duration, bitmap: Bitmap::from_rgba(raw.size.0 as u32, raw.size.1 as u32, px.as_flattened()) });
        }
    }
    pub fn drain(&mut self) -> Vec<Decoded> {
        let colours = self.colours;
        let left: Vec<Option<Raw>> = self.inner.flush_remaining().map_or(Vec::new(), |l| l.iter().map(|y| copied(y, colours)).collect());
        let mut out = Vec::new();
        for raw in left {
            self.give(raw, &mut out);
        }
        self.times.clear();
        out
    }
    pub fn flush(&mut self) {
        let _ = self.inner.flush_remaining();
        self.times.clear();
    }
}

fn copied(p: &DecodedYUV, colours: Option<(Codes, bool)>) -> Option<Raw> {
    let (w, h) = p.dimensions();
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (mut planes, mut bytes) = (Vec::new(), Vec::new());
    for (from, stride, w, h) in [(p.y(), p.strides().0, w, h), (p.u(), p.strides().1, cw, ch), (p.v(), p.strides().2, cw, ch)] {
        planes.push((bytes.len(), w));
        for y in 0..h {
            bytes.extend_from_slice(from.get(y * stride..)?.get(..w)?);
        }
    }
    let raw = Raw { layout: Layout::new("I420")?, size: (w, h), planes, bytes, weights: Weights::Bt601, full: false, codes: Codes::default() };
    Some(match colours {
        Some((codes, full)) => Raw { full, ..raw }.with_codes(codes),
        None => raw,
    })
}
