//! Sound and video: taking files apart, keeping what is buffered, and playing.
//!
//! The containers (MP4, WebM, Ogg, WAV, MP3, ADTS, FLAC) are read here. The
//! compressed streams in them are decoded by the operating system, except for
//! Vorbis, which it does not know. It is the output for the sound as well;
//! see `system`.

mod av1;
#[cfg(windows)]
mod avc;
pub mod avif;
mod bits;
mod buffer;
pub mod codecs;
pub mod desk;
mod devices;
mod flac;
mod flac_frame;
pub mod lock;
mod mp4;
mod mux;
mod ogg;
mod opus;
mod player;
pub mod raw;
mod sps;
mod plain;
mod record;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(not(windows))]
#[path = "nowhere.rs"]
mod system;
#[cfg(test)]
mod tests;
mod types;
#[cfg_attr(not(windows), allow(dead_code))]
mod vorbis;
mod webm;
mod whole;

pub use buffer::{Buffer, Ranges};
pub use mux::Container;
pub(crate) use player::Decoded;
pub use player::{Frame, Player};
pub use record::{encodes, News, Plan, Planes, Recorder};
pub use devices::{ask, devices, screen, Camera, Microphone};
pub use system::{enter, Speaker};
pub use whole::{decode_all, Sound};
pub use system::decodes;
pub use types::{can_play, split_type, Support};

use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    H265,
    Vp8,
    Vp9,
    Av1,
    Aac,
    Mp3,
    Opus,
    Flac,
    Vorbis,
    /// Plain samples: their size, and whether they are floating point.
    Pcm(u8, bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Video { width: u32, height: u32 },
    Audio { rate: u32, channels: u16 },
}

/// How the packets of a stream are to be understood.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// Its number in the file.
    pub id: u32,
    pub codec: Codec,
    pub shape: Shape,
    /// What the decoder has to know, in the form that the MP4 file has it.
    pub config: Vec<u8>,
    /// Quarters of a turn to the right that pictures need, and how wide a
    /// pixel is for its height.
    pub turn: u8,
    pub aspect: f32,
}
impl Track {
    /// How large its pictures are when shown.
    pub fn size(&self) -> Option<(u32, u32)> {
        let Shape::Video { width, height } = self.shape else { return None };
        let wide = (width as f32 * self.aspect).round() as u32;
        Some(if self.turn % 2 == 1 { (height, wide) } else { (wide, height) })
    }
    pub fn is_video(&self) -> bool {
        matches!(self.shape, Shape::Video { .. })
    }
}

/// One compressed frame. Times are in seconds.
#[derive(Clone, Debug)]
pub struct Packet {
    pub track: Arc<Track>,
    /// When it is decoded and when it is shown, which differ if frames refer
    /// to later ones.
    pub dts: f64,
    pub pts: f64,
    pub duration: f64,
    /// Whether decoding can start here.
    pub key: bool,
    /// How it is encrypted, if it is.
    pub lock: Option<lock::Lock>,
    /// A picture of its own whose brightness is the opacity of this one.
    pub alpha: Option<Arc<[u8]>>,
    pub data: Arc<[u8]>,
}

/// What comes out of a file as it is read.
#[derive(Clone, Debug)]
pub enum Item {
    /// The streams of the file and its length, if that is known. In streams
    /// made of pieces it can come again.
    Start { tracks: Vec<Arc<Track>>, duration: Option<f64> },
    Packet(Packet),
    /// What somebody needs to know to get keys for the file, in one of the
    /// forms of the registry of initialization data.
    Secret(&'static str, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Broken(pub &'static str);

pub(crate) type Read<T> = Result<T, Broken>;

/// Takes a file apart while it comes in.
pub struct Demuxer {
    kind: Option<Kind>,
    /// The first bytes, until they tell what the file is.
    head: Vec<u8>,
    strict: bool,
}
enum Kind {
    Mp4(mp4::Mp4),
    Webm(webm::Webm),
    Ogg(ogg::Ogg),
    Flac(flac::Flac),
    Plain(plain::Plain),
}

impl Default for Demuxer {
    fn default() -> Self {
        Demuxer::new()
    }
}

impl Demuxer {
    pub fn new() -> Demuxer {
        Demuxer { kind: None, head: Vec::new(), strict: false }
    }
    /// For media sources, where anything odd is an error.
    pub fn strict() -> Demuxer {
        Demuxer { strict: true, ..Demuxer::new() }
    }

    /// Reads on. All of `out` is good even if there is an error.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        if self.kind.is_none() {
            self.head.extend_from_slice(bytes);
            self.kind = Some(match sniff(&self.head) {
                Some(k) => k,
                None if self.head.len() < 64 => return Ok(()),
                None => return Err(Broken("unknown kind of file")),
            });
            match self.kind.as_mut() {
                Some(Kind::Mp4(d)) => d.strict = self.strict,
                Some(Kind::Webm(d)) => d.strict = self.strict,
                _ => {}
            }
            let head = std::mem::take(&mut self.head);
            return self.feed(&head, out);
        }
        self.feed(bytes, out)
    }
    fn feed(&mut self, bytes: &[u8], out: &mut Vec<Item>) -> Read<()> {
        match self.kind.as_mut() {
            Some(Kind::Mp4(d)) => d.push(bytes, out),
            Some(Kind::Webm(d)) => d.push(bytes, out),
            Some(Kind::Ogg(d)) => d.push(bytes, out),
            Some(Kind::Flac(d)) => d.push(bytes, out),
            Some(Kind::Plain(d)) => d.push(bytes, out),
            None => Ok(()),
        }
    }

    /// Whether it is in the middle of a piece with packets.
    pub fn is_within(&self) -> bool {
        match &self.kind {
            Some(Kind::Mp4(d)) => d.is_within(),
            Some(Kind::Webm(d)) => d.is_within(),
            Some(Kind::Plain(d)) => d.is_within(),
            _ => false,
        }
    }

    /// Forgets a piece that was cut off, but not what the streams are.
    pub fn reset(&mut self) {
        self.head.clear();
        match self.kind.as_mut() {
            Some(Kind::Mp4(d)) => d.reset(),
            Some(Kind::Webm(d)) => d.reset(),
            Some(Kind::Ogg(d)) => d.reset(),
            Some(Kind::Flac(d)) => d.reset(),
            Some(Kind::Plain(d)) => d.reset(),
            None => {}
        }
    }
}

fn sniff(b: &[u8]) -> Option<Kind> {
    if b.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return Some(Kind::Webm(webm::Webm::new()));
    }
    if b.starts_with(b"OggS") {
        return Some(Kind::Ogg(ogg::Ogg::default()));
    }
    if b.starts_with(b"fLaC") {
        return Some(Kind::Flac(flac::Flac::default()));
    }
    let boxes: [&[u8]; 9] = [b"ftyp", b"styp", b"moov", b"moof", b"sidx", b"free", b"skip", b"mdat", b"emsg"];
    if b.get(4..8).is_some_and(|t| boxes.contains(&t)) {
        return Some(Kind::Mp4(mp4::Mp4::new()));
    }
    plain::Plain::sniff(b).map(Kind::Plain)
}

static SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Keeps all players from making a sound, for when nobody is there to hear.
pub fn silence() {
    SILENT.store(true, std::sync::atomic::Ordering::Relaxed);
}
pub fn is_silent() -> bool {
    SILENT.load(std::sync::atomic::Ordering::Relaxed)
}
