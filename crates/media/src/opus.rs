//! Opus with any number of channels: several streams of one or two channels in
//! one packet (RFC 7845 §5.1.1), and packets of more than one frame.

use opus_pure::{Application, OpusDecoder, OpusEncoder, RateControl, Repacketizer, Signal};

/// How many samples of a channel a packet holds at most.
const MOST: usize = 5760;

pub struct Unpacker {
    streams: Vec<(OpusDecoder, usize)>,
    /// For each channel the one of the streams it comes from.
    mapping: Vec<u8>,
    gain: f32,
    /// How many samples at the beginning are not meant to be heard.
    pub skip: usize,
}
impl Unpacker {
    /// `head` is as in a `dOps` box; it may be missing for up to two channels.
    pub fn new(head: &[u8], channels: usize) -> Option<Unpacker> {
        let (channels, skip, gain, family) = match head {
            [_, ch, a, b, _, _, _, _, g, h, family, ..] => (*ch as usize, u16::from_be_bytes([*a, *b]) as usize, i16::from_be_bytes([*g, *h]), *family),
            _ => (channels, 0, 0, 0),
        };
        let (streams, pairs, mapping) = if family == 0 {
            (1, (channels == 2) as usize, vec![0, 1])
        } else {
            let (n, m) = (*head.get(11)? as usize, *head.get(12)? as usize);
            (n, m, head.get(13..13 + channels)?.to_vec())
        };
        if channels == 0 || family == 0 && channels > 2 || streams == 0 || pairs > streams {
            return None;
        }
        let streams = (0..streams).map(|i| {
            let n = if i < pairs { 2 } else { 1 };
            Some((OpusDecoder::new(48000, n).ok()?, n))
        });
        Some(Unpacker { streams: streams.collect::<Option<_>>()?, mapping: mapping[..channels].to_vec(), gain: 10f32.powf(gain as f32 / 256.0 / 20.0), skip })
    }
    pub fn channels(&self) -> usize {
        self.mapping.len()
    }
    /// The samples of a packet, 48000 of each channel in a second.
    pub fn unpack(&mut self, mut packet: &[u8]) -> Option<Vec<f32>> {
        let last = self.streams.len() - 1;
        let mut parts: Vec<Vec<f32>> = Vec::new();
        let mut frames = MOST;
        for (i, (d, n)) in self.streams.iter_mut().enumerate() {
            let own;
            let p = if i == last {
                packet
            } else {
                (own, packet) = first(packet)?;
                &own
            };
            if p.is_empty() {
                return None;
            }
            let mut to = vec![0f32; MOST * *n];
            frames = frames.min(d.decode(p, MOST, &mut to).ok()?);
            // Each channel by itself.
            for c in 0..*n {
                parts.push(to.iter().skip(c).step_by(*n).copied().collect());
            }
        }
        let gain = self.gain;
        let mapping = &self.mapping;
        Some((0..frames).flat_map(|f| mapping.iter().map({ let parts = &parts; move |&m| parts.get(m as usize).map_or(0.0, |p| p[f] * gain) })).collect())
    }
}

/// Takes the first packet out of several, where all but the last say how long
/// they are (RFC 6716, appendix B).
fn first(b: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    fn length(b: &[u8], at: &mut usize) -> Option<usize> {
        let a = *b.get(*at)? as usize;
        *at += 1;
        if a < 252 {
            return Some(a);
        }
        *at += 1;
        Some(*b.get(*at - 1)? as usize * 4 + a)
    }
    let mut at = 1;
    let mut head = vec![*b.first()?];
    let size = match b[0] & 3 {
        0 => length(b, &mut at)?,
        1 => length(b, &mut at)? * 2,
        2 => {
            let one = length(b, &mut at)?;
            head.extend(&b[1..at]);
            one + length(b, &mut at)?
        }
        _ => {
            let kind = *b.get(at)?;
            at += 1;
            let mut padding = 0;
            if kind & 0x40 != 0 {
                loop {
                    let n = *b.get(at)? as usize;
                    at += 1;
                    padding += n.min(254);
                    if n < 255 {
                        break;
                    }
                }
            }
            let frames = (kind & 63) as usize;
            let mut size = padding;
            let mut end = at;
            if kind & 0x80 != 0 {
                for _ in 0..frames {
                    end = at;
                    size += length(b, &mut at)?;
                }
            } else {
                size += length(b, &mut at)? * frames;
            }
            head.extend(&b[1..end]);
            size
        }
    };
    head.extend(b.get(at..at + size)?);
    Some((head, &b[at + size..]))
}

/// How packets are to be made.
#[derive(Clone, Copy, Debug)]
pub struct Way {
    pub rate: u32,
    pub channels: usize,
    /// In a second, or 0.
    pub bits: u32,
    pub constant: bool,
    /// In microseconds.
    pub frame: u32,
    pub complexity: i32,
    /// 0 for anything, 1 for speech, 2 for little delay.
    pub purpose: u8,
    /// 0 for not known, 1 for music, 2 for a voice.
    pub signal: u8,
    /// Hardly anything is sent for silence.
    pub quiet: bool,
    pub repeats: bool,
    /// In a hundred.
    pub loss: i32,
}
pub struct Packer {
    streams: Vec<OpusEncoder>,
    way: Way,
    /// How many frames are in a packet, and how many samples in a frame.
    frames: usize,
    each: usize,
}
impl Packer {
    pub fn new(way: Way) -> Option<Packer> {
        // Those above 60 ms, and some others, are put together from shorter ones.
        let one = [60_000, 40_000, 20_000, 10_000, 5000, 2500].into_iter().find(|n| way.frame % n == 0 && (way.frame == *n || *n <= 20_000))?;
        let what = match way.purpose {
            1 => Application::Voip,
            2 => Application::RestrictedLowDelay,
            _ => Application::Audio,
        };
        // Up to two channels are one stream; of more, each has its own.
        let (count, wide) = if way.channels <= 2 { (1, way.channels) } else { (way.channels, 1) };
        let mut streams = Vec::with_capacity(count);
        for _ in 0..count {
            let mut e = OpusEncoder::new(way.rate as i32, wide, what).ok()?;
            if way.bits > 0 {
                e.bitrate_bps = (way.bits as usize / count).clamp(6000, 510_000) as i32;
            }
            if way.constant {
                e.rate_control = RateControl::Cbr;
            }
            e.complexity = way.complexity;
            e.use_dtx = way.quiet;
            e.use_inband_fec = way.repeats;
            e.packet_loss_perc = way.loss;
            e.signal_type = match way.signal {
                1 => Some(Signal::Music),
                2 => Some(Signal::Voice),
                _ => None,
            };
            streams.push(e);
        }
        Some(Packer { streams, way, frames: (way.frame / one) as usize, each: (way.rate as u64 * one as u64 / 1_000_000) as usize })
    }
    /// How many samples of each channel are in a packet.
    pub fn size(&self) -> usize {
        self.frames * self.each
    }
    /// Makes a packet, or none if there is nothing worth to be sent.
    pub fn pack(&mut self, samples: &[f32]) -> Option<Option<Vec<u8>>> {
        let (all, count) = (self.way.channels, self.streams.len());
        let mut out = Vec::new();
        for (i, e) in self.streams.iter_mut().enumerate() {
            let own: Vec<f32>;
            let samples = if count == 1 {
                samples
            } else {
                own = samples.iter().skip(i).step_by(all).copied().collect();
                &own
            };
            let wide = if count == 1 { all } else { 1 };
            let mut r = Repacketizer::new();
            let mut one = Vec::new();
            for part in samples.chunks_exact(self.each * wide) {
                let mut to = vec![0u8; 1275 * 3];
                let n = e.encode(part, self.each, &mut to).ok()?;
                to.truncate(n);
                if self.frames > 1 || count > 1 {
                    // Frames of another kind do not go into the same packet.
                    let _ = r.cat(&to);
                } else {
                    one = to;
                }
            }
            if self.frames == 1 && count == 1 {
                if one.len() <= 2 && self.way.quiet {
                    return Some(None);
                }
                out = one;
            } else if i + 1 < count {
                r.out_self_delimited_into(&mut out).ok()?;
            } else {
                r.out_into(&mut out).ok()?;
            }
        }
        Some(Some(out))
    }
    /// An `OpusHead` (RFC 7845 §5.1) for what is made; `rate` is that of what
    /// comes in.
    pub fn head(&self, rate: u32) -> Vec<u8> {
        let channels = self.way.channels as u8;
        let mut c = b"OpusHead\x01".to_vec();
        c.push(channels);
        c.extend(((self.streams[0].lookahead() as u32 * (48000 / self.way.rate)) as u16).to_le_bytes());
        c.extend(rate.to_le_bytes());
        c.extend([0, 0]);
        if channels <= 2 {
            c.push(0);
        } else {
            c.extend([255, channels, 0]);
            c.extend(0..channels);
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_channels_and_long_packets() {
        for (channels, frame) in [(1, 20_000), (2, 7500), (5, 20_000), (2, 120_000)] {
            let way = Way { rate: 48000, channels, bits: 0, constant: false, frame, complexity: 5, purpose: 2, signal: 0, quiet: false, repeats: false, loss: 0 };
            let mut p = Packer::new(way).unwrap();
            let head = p.head(48000);
            // As a `dOps` box has it.
            let mut box_ = vec![0, head[9], head[11], head[10], 0, 0, 0, 0, 0, 0];
            box_.extend(&head[18..]);
            let mut u = Unpacker::new(&box_, channels).unwrap();
            let samples: Vec<f32> = (0..p.size()).flat_map(|i| (0..channels).map(move |c| ((i as f32) * 0.05 * (c + 1) as f32).sin() * 0.3)).collect();
            let packet = p.pack(&samples).unwrap().unwrap();
            assert_eq!(u.unpack(&packet).unwrap().len(), samples.len(), "{channels} {frame}");
        }
    }
}
