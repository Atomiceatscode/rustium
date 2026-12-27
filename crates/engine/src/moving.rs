//! Images with several pictures: GIF, PNG and WebP, and SVG with animations.

use crate::core::{Core, Env, Shared};
use crate::fetcher::{Fetcher, Offline};
use crate::motion::FRAME;
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frames};
use crate::page::Page;
use rustium_css::Viewport;
use rustium_media::avif;
use rustium_net::Response;
use rustium_paint::{Bitmap, Canvas, Drawing, Pictures, Resources};
use std::io::Cursor;
use std::rc::Rc;
use std::time::Instant;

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
    if avif::moves(data.as_ref()) {
        let (l, rounds) = avif::sequence(data.as_ref())?;
        let one = |(raw, ms): (rustium_media::raw::Raw, f64)| {
            let (w, h) = raw.size;
            let img = image::RgbaImage::from_raw(w as u32, h as u32, raw.rgba((0, 0, w, h))?.into_flattened())?;
            Some(Ok(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(ms.round() as u32, 1))))
        };
        return Some((Frames::new(Box::new(l.into_iter().map_while(one))), rounds));
    }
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
    let has = |s: &[u8]| data.windows(s.len()).any(|w| w == s);
    if is_drawing(data) {
        return has(b"<animate") || has(b"<set") || has(b":animate") || has(b"@keyframes") || has(b"@-webkit-keyframes");
    }
    if avif::moves(data) {
        return true;
    }
    if !data.starts_with(b"GIF8") && !data.starts_with(b"RIFF") && !data.starts_with(b"\x89PNG") {
        return false;
    }
    if data.starts_with(b"\x89PNG") && !data[..data.len().min(4096)].windows(4).any(|w| w == b"acTL") {
        return false;
    }
    frames(data.to_vec()).is_some_and(|(f, _)| f.take(2).filter(Result::is_ok).count() == 2)
}

fn is_drawing(data: &[u8]) -> bool {
    String::from_utf8_lossy(&data[..data.len().min(1024)]).contains("<svg")
}

thread_local! {
    /// What the documents inside images have in common.
    static INSIDE: (Env, Offline) = {
        let (f, net) = Fetcher::offline();
        (Shared::new(f), net)
    };
}
/// An SVG image is a page of its own, painted again for each frame.
fn drawing(r: Response) -> Drawing {
    let mut page: Option<Page> = None;
    Box::new(move |(size, pixels)| {
        let (w, h) = (pixels.0.clamp(1, 4096), pixels.1.clamp(1, 4096));
        let view = Viewport { width: size.0, height: size.1, scale: w as f32 / size.0.max(1.0), ..Default::default() };
        let page = page.get_or_insert_with(|| INSIDE.with(|(env, net)| Page::picture(&r, view, env, net)));
        page.set_viewport(view);
        page.tick();
        page.update();
        let mut c = Canvas::new(w as i32, h as i32);
        page.paint_over(&mut c);
        let b = Bitmap { width: w, height: h, size, pixels: std::mem::take(&mut c.pixels), vector: None, turned: 0, exact: None, wide: None };
        let next = page.next_wake().map(|t| (t.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0).max(FRAME));
        Some((b, next))
    })
}

/// Makes an image move that has been added already.
pub(crate) fn add(res: &mut Resources, key: &str, r: Response) {
    if is_drawing(&r.body) {
        // Those that choose a part of the picture stay as they are.
        if res.images.get(key).is_some_and(|b| b.vector.is_some() && b.size.0 > 0.0 && b.size.1 > 0.0) {
            res.move_drawing(key, drawing(r));
        }
        return;
    }
    let data = Data(r.body.into());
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

/// All pictures of an image that moves, with how many milliseconds each stays,
/// and how often they are repeated, if not for ever.
#[allow(clippy::type_complexity)]
pub(crate) fn all(data: Vec<u8>) -> Option<(Vec<(Bitmap, f64)>, Option<u32>)> {
    let (f, rounds) = frames(data)?;
    let one = |f: image::Frame| {
        let (n, d) = f.delay().numer_denom_ms();
        let b = f.buffer();
        let mut out = Bitmap::from_rgba(b.width(), b.height(), b);
        out.exact = Some(rustium_paint::Exact::Pixels(b.as_chunks::<4>().0.to_vec().into()));
        (out, n as f64 / d.max(1) as f64)
    };
    Some((f.map_while(Result::ok).map(one).collect(), rounds))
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
