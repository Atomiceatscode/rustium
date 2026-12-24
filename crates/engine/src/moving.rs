//! Images with several pictures: GIF, PNG and WebP.

use crate::core::Core;
use crate::motion::FRAME;
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frames};
use rustium_paint::{Bitmap, Pictures, Resources};
use std::io::Cursor;
use std::rc::Rc;

/// The data of an image, as something that can be read for as long as needed.
#[derive(Clone)]
struct Data(Rc<[u8]>);
impl AsRef<[u8]> for Data {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn frames<T: AsRef<[u8]> + 'static>(data: T) -> Option<(Frames<'static>, Option<u32>)>
where
    Cursor<T>: std::io::BufRead + std::io::Seek,
{
    let start: [u8; 4] = data.as_ref().get(..4)?.try_into().ok()?;
    let has = |s: &[u8]| data.as_ref().windows(s.len()).any(|w| w == s);
    let says = start != *b"GIF8" || has(b"NETSCAPE2.0") || has(b"ANIMEXTS1.0");
    let data = Cursor::new(data);
    let count = |c: image::metadata::LoopCount| match c {
        image::metadata::LoopCount::Infinite => None,
        image::metadata::LoopCount::Finite(n) => Some(n.get()),
    };
    Some(match &start {
        b"GIF8" => {
            let d = GifDecoder::new(data).ok()?;
            // Without word about it, there is just one round.
            let n = if says { count(d.loop_count()) } else { Some(0) };
            (d.into_frames(), n)
        }
        b"RIFF" => {
            let d = WebPDecoder::new(data).ok().filter(|d| d.has_animation())?;
            let n = count(d.loop_count()).map(|n| n - 1);
            (d.into_frames(), n)
        }
        b"\x89PNG" => {
            let d = PngDecoder::new(data).ok().filter(|d| d.is_apng().unwrap_or(false))?.apng().ok()?;
            let n = count(d.loop_count()).map(|n| n - 1);
            (d.into_frames(), n)
        }
        _ => return None,
    })
}

/// Whether an image has more than one picture.
pub(crate) fn is_moving(data: &[u8]) -> bool {
    if !data.starts_with(b"GIF8") && !data.starts_with(b"RIFF") && !data.starts_with(b"\x89PNG") {
        return false;
    }
    if data.starts_with(b"\x89PNG") && !data[..data.len().min(4096)].windows(4).any(|w| w == b"acTL") {
        return false;
    }
    frames(data.to_vec()).is_some_and(|(f, _)| f.take(2).filter(Result::is_ok).count() == 2)
}

/// Makes an image move that has been added already.
pub(crate) fn add(res: &mut Resources, key: &str, data: Rc<[u8]>) {
    let data = Data(data);
    let Some((_, rounds)) = frames(data.clone()) else { return };
    let start = move || {
        let (f, _) = frames(data.clone())?;
        let pictures = f.map_while(Result::ok).map(|f| {
            let (n, d) = f.delay().numer_denom_ms();
            let delay = n as f64 / d.max(1) as f64;
            let b = f.buffer();
            // Pages count on this for those that do not say how long.
            (Bitmap::from_rgba(b.width(), b.height(), b), if delay <= 10.0 { 100.0 } else { delay })
        });
        Some(Box::new(pictures) as Pictures)
    };
    res.move_image(key, rounds, Box::new(start));
}

impl Core {
    pub(crate) fn step_images(&mut self, now: f64) {
        if self.res.step_images(now) {
            self.generation += 1;
            self.canvas_changed = true;
        }
    }
    pub(crate) fn images_wake(&self) -> Option<f64> {
        self.res.images_wake().map(|t| t.max(self.motion.now + FRAME))
    }
}
