//! Decodes a whole file of sound at once.

use crate::player::Decoded;
use crate::system::{self, Decoder};
use crate::{Demuxer, Item, Shape, Track};
use std::sync::Arc;

pub struct Sound {
    pub rate: u32,
    pub channels: usize,
    /// Of all channels in turn.
    pub samples: Vec<f32>,
}

/// The first stream of sound in a file, or nothing if that cannot be read.
pub fn decode_all(bytes: &[u8]) -> Option<Sound> {
    let _system = system::enter();
    let mut items = Vec::new();
    let read = Demuxer::new().push(bytes, &mut items);
    if read.is_err() && items.is_empty() {
        return None;
    }
    let mut decoder: Option<(Arc<Track>, Decoder)> = None;
    let mut out = Vec::new();
    for i in items {
        let Item::Packet(p) = i else { continue };
        if !matches!(p.track.shape, Shape::Audio { .. }) {
            continue;
        }
        if decoder.is_none() {
            decoder = Some((p.track.clone(), Decoder::new(&p.track)?));
        }
        if let Some((t, d)) = &mut decoder {
            if Arc::ptr_eq(t, &p.track) {
                d.push(&p, &mut out);
            }
        }
    }
    out.extend(decoder?.1.drain());
    let mut all: Option<Sound> = None;
    for d in out {
        let Decoded::Audio { pts, rate, channels, samples } = d else { continue };
        let channels = channels as usize;
        let s = all.get_or_insert_with(|| Sound { rate, channels, samples: Vec::new() });
        if (s.rate, s.channels) != (rate, channels) {
            break;
        }
        // What comes before the beginning only gets the decoder going.
        let early = if s.samples.is_empty() && pts < 0.0 { ((-pts * rate as f64).round() as usize * channels).min(samples.len()) } else { 0 };
        s.samples.extend(&samples[early..]);
    }
    all.filter(|s| !s.samples.is_empty())
}
