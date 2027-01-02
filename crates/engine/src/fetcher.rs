//! Background loading: worker threads that fetch URLs and decode images.

use rustium_css::gradient::Space;
use rustium_media::avif;
use rustium_net::{mime_essence, Client, Request, Response, Socket, SocketEvent};
use rustium_paint::Bitmap;
use rustium_url::Url;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Identifies the page load a request belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoadId(pub u64);

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Document,
    /// Something that the page will need, by its absolute URL.
    Preload(String),
    /// Someone who waits for such a thing, by their number.
    Ahead(u32),
    /// A script, by its number in the page.
    Script(u32),
    /// A request of a script, by its number.
    Fetch(u32),
    /// A connection of a script, by its number.
    Socket(u32),
    /// A WebTransport session of a script.
    Carrier(u32),
    /// A style sheet, by its slot in the page.
    Sheet(usize),
    /// An image, by the URL the page uses for it.
    Image(String),
    /// Another document that elements refer to, by the address they use.
    External(String),
    /// A web font, by its absolute URL.
    Font(String),
    Icon,
    /// A file for the user, by the name it should have, if that is known.
    Download(String),
    /// A message for a port, by its number.
    Mail(u64),
    /// News of a worker, by its number.
    Worker(u32),
    /// A new connection to a shared worker, by its port.
    Connect(u64),
    /// News of a player of sound or video, by its number.
    Media(u32),
    /// Something from a camera, a microphone or a recorder.
    Capture(u32),
    /// News of the databases that a page uses.
    Idb,
    /// News of service workers.
    Service,
    /// News of audio contexts, or of a worklet.
    Audio,
    /// How long a request took that will be answered next.
    Timing,
    /// Nothing but a reason to look around.
    Wake,
}

pub struct Job {
    pub load: LoadId,
    pub kind: Kind,
    pub url: Url,
    pub request: Request,
    /// What made the page ask, if it is to find it among its resources, and
    /// whether the page may read the answer by CORS and waits for it.
    pub initiator: Option<(&'static str, bool, bool)>,
}

/// One whose redirects are followed step by step, as each address may have a
/// service worker, and how many there have been.
type Steps = Option<(Fetcher, u32)>;

/// What a page gets to know about how something was loaded.
pub struct Timed {
    pub url: Url,
    pub initiator: &'static str,
    pub cors: bool,
    /// Nothing was shown before it was there.
    pub blocking: bool,
    pub start: std::time::Instant,
    pub end: std::time::Instant,
    /// The rest, with the status and the type, unless it failed.
    pub rest: Option<(Box<rustium_net::Timing>, u16, String)>,
}

/// Something that a page did not get, or would not have got, because it does
/// not say that it can be embedded.
pub struct Unwelcome {
    pub url: Url,
    pub dest: String,
    /// Whether that is reported for the header which only reports, and for the
    /// one that counts.
    pub told: [bool; 2],
}
impl Unwelcome {
    pub(crate) fn of(url: &Url, request: &Request, r: &Result<Response, String>) -> Option<Unwelcome> {
        let told = match r {
            Ok(r) => [r.headers.get(":unwelcome").is_some(), false],
            Err(e) => [e.ends_with("reported"), e.starts_with(rustium_net::UNWELCOME)],
        };
        let dest = request.headers.iter().find(|h| h.0.eq_ignore_ascii_case("sec-fetch-dest")).map_or("", |h| h.1.as_str());
        let dest = if dest == "empty" { "" } else { dest }.to_string();
        (told[0] || told[1]).then(|| Unwelcome { url: request.first.as_ref().unwrap_or(url).clone(), dest, told })
    }
}

pub enum Payload {
    Response(Response),
    /// A piece of a response that is still loading.
    Part(rustium_net::parts::Part),
    Image(Bitmap, Box<Response>),
    /// Unpacked OpenType data.
    Font(Vec<u8>),
    Socket(SocketEvent),
    Carrier(rustium_net::CarrierEvent),
    Worker(crate::worker::WorkerEvent),
    Timing(Box<Timed>),
    Unwelcome(Box<Unwelcome>),
    /// News in a form that the boot code reads.
    News(Vec<crate::post::Item>),
    Nothing,
}

pub struct Reply {
    pub load: LoadId,
    pub kind: Kind,
    pub result: Result<Payload, String>,
}

pub(crate) type Deliver = Arc<dyn Fn(Reply) + Send + Sync>;

/// A job, whom to give the result, and the response if it is there already.
type Order = (Job, Deliver, Option<Result<Response, String>>, Steps);

#[derive(Clone)]
pub struct Fetcher {
    jobs: Sender<Order>,
    deliver: Deliver,
    pub client: Arc<Client>,
    /// In a service worker, the scripts that it was installed with.
    pub(crate) scripts: Option<Arc<crate::service::Scripts>>,
}

const WORKERS: usize = 12;

impl Fetcher {
    /// Starts the workers. `deliver` is called on them with each result.
    pub fn new(deliver: impl Fn(Reply) + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel::<Order>();
        let rx = Arc::new(Mutex::new(rx));
        let client = Arc::new(Client::new());
        client.share();
        let deliver: Deliver = Arc::new(deliver);
        for _ in 0..WORKERS {
            let (rx, client) = (rx.clone(), client.clone());
            let work = move || {
                while let Some((job, deliver, ready, steps)) = next(&rx) {
                    let start = std::time::Instant::now();
                    let response = match ready {
                        Some(r) => r,
                        None => client.fetch(&job.url, &job.request).map_err(|e| e.to_string()),
                    };
                    if let Some(r) = response.as_ref().ok().filter(|_| !job.request.anonymous) {
                        let q = &job.request;
                        let near = q.initiator.as_ref().or(q.referrer.as_ref()).filter(|_| !q.navigation).map(rustium_net::site);
                        clear_storage(r, &near.into_iter().chain(q.place.around.iter().cloned()).collect::<Vec<_>>());
                    }
                    let response = match (response, steps) {
                        (Ok(r), Some((f, hops))) if rustium_net::is_redirect(&r) => {
                            f.follow(job, &r, hops);
                            continue;
                        }
                        (r, _) => r,
                    };
                    if let Some((initiator, cors, blocking)) = job.initiator.filter(|_| matches!(job.url.scheme.as_str(), "http" | "https")) {
                        let rest = response.as_ref().ok().and_then(|r| Some((r.timing.clone()?, r.status, r.content_type().to_string())));
                        let timed = Timed { url: job.url.clone(), initiator, cors, blocking, start, end: std::time::Instant::now(), rest };
                        deliver(Reply { load: job.load, kind: Kind::Timing, result: Ok(Payload::Timing(Box::new(timed))) });
                    }
                    if let Some(u) = Unwelcome::of(&job.url, &job.request, &response).filter(|_| job.kind != Kind::Document) {
                        deliver(Reply { load: job.load, kind: Kind::Timing, result: Ok(Payload::Unwelcome(Box::new(u))) });
                    }
                    let result = run(&job, response);
                    deliver(Reply { load: job.load, kind: job.kind, result });
                }
            };
            // SVG images are laid out here, which can recurse deeply.
            let spawned = std::thread::Builder::new().name("fetch".into()).stack_size(32 << 20).spawn(work);
            spawned.expect("failed to start a worker thread");
        }
        Fetcher { jobs: tx, deliver, client, scripts: None }
    }

    /// One that loads nothing, and what it was asked for.
    pub(crate) fn offline() -> (Fetcher, Offline) {
        let (jobs, asked) = channel::<Order>();
        let client = Arc::new(Client::new());
        (Fetcher { jobs, deliver: Arc::new(|_| {}), client: client.clone(), scripts: None }, Offline { asked, client })
    }

    /// One with the same threads that delivers to someone else.
    pub(crate) fn sharing(&self, deliver: impl Fn(Reply) + Send + Sync + 'static) -> Self {
        Fetcher { jobs: self.jobs.clone(), deliver: Arc::new(deliver), client: self.client.clone(), scripts: None }
    }
    pub(crate) fn set_deliver(&mut self, d: Deliver) {
        self.deliver = d;
    }
    pub(crate) fn deliver(&self) -> Deliver {
        self.deliver.clone()
    }

    /// Delivers something that is known already like any other result.
    pub fn answer(&self, r: Reply) {
        (self.deliver)(r);
    }

    /// Opens a WebSocket, whose events come as replies.
    pub fn connect(&self, load: LoadId, id: u32, url: Url, protocols: Vec<String>, origin: (String, Vec<String>), one_by_one: bool) -> Socket {
        let deliver = self.deliver.clone();
        Socket::open(self.client.clone(), url, protocols, origin, one_by_one, move |e| {
            deliver(Reply { load, kind: Kind::Socket(id), result: Ok(Payload::Socket(e)) });
        })
    }

    /// Opens a WebTransport session, whose events come as replies.
    pub fn carry(&self, load: LoadId, id: u32, url: Url, options: rustium_net::CarrierOptions) -> rustium_net::Carrier {
        let deliver = self.deliver.clone();
        rustium_net::Carrier::open(self.client.clone(), url, options, move |e| {
            deliver(Reply { load, kind: Kind::Carrier(id), result: Ok(Payload::Carrier(e)) });
        })
    }

    pub fn send(&self, mut job: Job) {
        job.request.navigation = job.kind == Kind::Document;
        if job.request.navigation && !job.request.headers.iter().any(|h| h.0.eq_ignore_ascii_case("sec-fetch-mode")) {
            for (k, v) in [("Sec-Fetch-Dest", "document"), ("Sec-Fetch-Mode", "navigate"), ("Upgrade-Insecure-Requests", "1")] {
                job.request.headers.push((k.into(), v.into()));
            }
        }
        if job.request.navigation && job.request.place.around.is_empty() {
            job.request.place.hints = crate::hints::for_window();
        }
        // What changes something tells where it comes from.
        if job.request.navigation && job.request.method == "POST" && !job.request.headers.iter().any(|h| h.0.eq_ignore_ascii_case("origin")) {
            let r = &job.request;
            let from = r.initiator.as_ref().or(r.referrer.as_ref());
            let hidden = from.is_none_or(|f| r.policy.hides_origin(f, &job.url));
            let origin = from.filter(|_| !hidden).map_or("null".into(), |f| f.origin());
            job.request.headers.push(("Origin".into(), origin));
        }
        // A blob is looked up now, as its address may stop working any time.
        let ready = (job.url.scheme == "blob").then(|| self.client.fetch(&job.url, &job.request).map_err(|e| e.to_string()));
        if let (Kind::Script(_), Some(s)) = (&job.kind, &self.scripts) {
            let ready = ready.or_else(|| s.get(&job.url));
            let (s, url, deliver) = (s.clone(), job.url.clone(), self.deliver.clone());
            let keep: Deliver = Arc::new(move |r| {
                if let Ok(Payload::Response(x)) = &r.result {
                    s.put(&url, x);
                }
                deliver(r);
            });
            let _ = self.jobs.send((job, keep, ready, None));
            return;
        }
        if let Some(job) = if ready.is_none() { crate::service::intercept(self, job, 0) } else { return self.queue(job, ready) } {
            if job.kind == Kind::Document && crate::service::exist() {
                return self.step(job, 0);
            }
            self.queue(job, None);
        }
    }
    /// Has a job done, with the response if it is known already.
    pub(crate) fn queue(&self, job: Job, ready: Option<Result<Response, String>>) {
        // The threads only stop when the program exits.
        let _ = self.jobs.send((job, self.deliver.clone(), ready, None));
    }
    /// Has the redirects of a document given back.
    pub(crate) fn step(&self, mut job: Job, hops: u32) {
        job.request.keep_redirects = true;
        let _ = self.jobs.send((job, self.deliver.clone(), None, Some((self.clone(), hops))));
    }
}

/// Does what a `Clear-Site-Data` header says of the storage.
fn clear_storage(r: &Response, around: &[String]) {
    let told = r.headers.all("clear-site-data").filter(|_| rustium_net::is_trustworthy(&r.url));
    if told.is_some_and(|t| rustium_net::clears(&t, "storage")) {
        let place = crate::core::partitioned(&r.url.origin(), around);
        crate::files::clear_all(&place);
        crate::service::clear(&place);
        crate::core::cleared().push(place);
    }
}

/// What a page inside an image has asked for.
pub(crate) struct Offline {
    asked: Receiver<Order>,
    client: Arc<Client>,
}
impl Offline {
    /// The answers. Only what is in the addresses themselves can be loaded.
    pub fn answers(&self) -> Vec<Reply> {
        let answer = |(job, ..): Order| {
            let response = match job.url.scheme.as_str() {
                "data" => self.client.fetch(&job.url, &job.request).map_err(|e| e.to_string()),
                _ => Err("images load nothing".to_string()),
            };
            let result = run(&job, response);
            Reply { load: job.load, kind: job.kind, result }
        };
        self.asked.try_iter().map(answer).collect()
    }
}

fn next(rx: &Mutex<Receiver<Order>>) -> Option<Order> {
    rx.lock().unwrap_or_else(|e| e.into_inner()).recv().ok()
}

fn run(job: &Job, response: Result<Response, String>) -> Result<Payload, String> {
    let r = response?;
    match &job.kind {
        Kind::Document | Kind::Download(_) | Kind::Fetch(_) | Kind::Socket(_) | Kind::Carrier(_) | Kind::Mail(_) | Kind::Worker(_) | Kind::Connect(_) | Kind::Media(_) | Kind::Capture(_) | Kind::Idb | Kind::Service | Kind::Audio | Kind::Timing | Kind::Wake => Ok(Payload::Response(r)),
        Kind::Preload(k) if k.starts_with("prefetch:") => Ok(Payload::Response(r)),
        _ if r.status >= 400 && !matches!(job.kind, Kind::Image(_)) => Err(format!("HTTP status {}", r.status)),
        Kind::Sheet(_) | Kind::Script(_) | Kind::Preload(_) | Kind::Ahead(_) | Kind::External(_) => Ok(Payload::Response(r)),
        Kind::Font(_) => {
            let font = std::panic::catch_unwind(|| rustium_layout::woff::unpack(&r.body));
            font.unwrap_or(None).map(Payload::Font).ok_or_else(|| "unsupported font".to_string())
        }
        Kind::Image(k) if k.contains('\u{1}') && !rustium_css::tokenizer::wishes(k).1.integrity.is_none_or(|i| crate::policy::is_intact(&i, &r.body)) => {
            Err("the digest of the image is another".to_string())
        }
        Kind::Image(_) | Kind::Icon => {
            // A malformed image must not take the worker down with it.
            let fragment = job.url.fragment.as_deref().unwrap_or("");
            let decoded = std::panic::catch_unwind(|| decode_part(&r.body, &r.content_type(), fragment));
            // Only the further pictures of those that move are needed later.
            let moves = std::panic::catch_unwind(|| crate::moving::is_moving(&r.body)).unwrap_or(false);
            let body = |r: &mut Response| if moves { std::mem::take(&mut r.body) } else { Vec::new() };
            decoded.unwrap_or(None).map(|b| { let mut r = r; Payload::Image(b, Box::new(Response { body: body(&mut r), ..r })) }).ok_or_else(|| "unsupported image".to_string())
        }
    }
}

/// Decodes an image, trusting its content over the declared type.
pub fn decode_image(bytes: &[u8], content_type: &str) -> Option<Bitmap> {
    decode_part(bytes, content_type, "")
}

fn decode_part(bytes: &[u8], content_type: &str, fragment: &str) -> Option<Bitmap> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    if mime_essence(content_type) == "image/svg+xml" || start.contains("<svg") {
        // They may contain further images, but cannot load any.
        let inner = |url: &str| {
            let (mime, body) = rustium_net::data::parse(&rustium_url::Url::parse(url).ok()?)?;
            decode_image(&body, &mime)
        };
        return rustium_paint::render_svg_with(&rustium_net::decode_xml(bytes, content_type).0, 128.0, fragment, &inner);
    }
    decode_picture(bytes).or_else(|| decode_picture(&mend_png(bytes)?))
}
/// Corrects the checksums of a PNG file. Pages have files where one is wrong,
/// and their pictures are fine otherwise.
fn mend_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n").map(|_| bytes.to_vec())?;
    let mut at = 8;
    while let Some(n) = out.get(at..at + 4).and_then(|n| n.try_into().ok()).map(u32::from_be_bytes) {
        let end = at + 8 + n as usize;
        let sum = !out.get(at + 4..end)?.iter().fold(u32::MAX, |c, &b| (0..8).fold(c ^ b as u32, |c, _| c >> 1 ^ if c & 1 == 1 { 0xedb8_8320 } else { 0 }));
        out.get_mut(end..end + 4)?.copy_from_slice(&sum.to_be_bytes());
        at = end + 4;
    }
    (out != bytes).then_some(out)
}
/// The pixels of an image with colours that alpha is not multiplied into.
pub(crate) fn exact_pixels(b: &Bitmap) -> Arc<Vec<[u8; 4]>> {
    match &b.exact {
        Some(rustium_paint::Exact::Pixels(p)) => return p.clone(),
        Some(rustium_paint::Exact::File(f)) => {
            if let Some((rgba, ..)) = decode_rgba(f, Space::Srgb).or_else(|| decode_rgba(&mend_png(f)?, Space::Srgb)) {
                if (rgba.width(), rgba.height()) == (b.width, b.height) {
                    return Arc::new(rgba.as_chunks::<4>().0.to_vec());
                }
            }
        }
        None => {}
    }
    Arc::new(b.pixels.iter().map(crate::js::straight).collect())
}
/// The pixels of a file as they are written there, without regard to what its
/// colour profile says about them.
pub(crate) fn unconverted(bytes: &[u8]) -> Option<Vec<[u8; 4]>> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).ok();
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Some(img.into_rgba8().as_chunks::<4>().0.to_vec())
}
/// The picture with its wide colours at hand, if it has any.
pub(crate) fn with_wide(b: Rc<Bitmap>) -> Rc<Bitmap> {
    if let Some(rustium_paint::Wide::Deep(space, l)) = &b.wide {
        let l = rustium_paint::spaces::flat_in(l, *space, Space::DisplayP3);
        return Rc::new(Bitmap { wide: Some(rustium_paint::Wide::Pixels(Arc::new(l))), ..(*b).clone() });
    }
    let Some(rustium_paint::Wide::File(f)) = &b.wide else { return b };
    let found = decode_rgba(f, Space::DisplayP3).or_else(|| decode_rgba(&mend_png(f)?, Space::DisplayP3));
    let found = found.map(|x| x.0).filter(|p| (p.width(), p.height()) == (b.width, b.height));
    let wide = found.map(|p| rustium_paint::Wide::Pixels(Arc::new(Bitmap::from_rgba(p.width(), p.height(), &p).pixels)));
    Rc::new(Bitmap { wide, ..(*b).clone() })
}
fn decode_picture(bytes: &[u8]) -> Option<Bitmap> {
    let (rgba, orientation, exif, (w, h), wide) = decode_rgba(bytes, Space::Srgb)?;
    let own = own_size(&exif, w, h);
    let mut b = Bitmap::from_rgba(rgba.width(), rgba.height(), &rgba);
    b.turned = orientation.map_or(0, |o| o.to_exif());
    if rgba.as_chunks::<4>().0.iter().any(|p| p[3] < 255 && *p != [0; 4]) {
        b.exact = Some(rustium_paint::Exact::File(Arc::new(bytes.to_vec())));
    }
    if wide {
        b.wide = Some(rustium_paint::Wide::File(Arc::new(bytes.to_vec())));
    }
    if let Some((w, h)) = own {
        b.size = if b.turned > 4 { (h, w) } else { (w, h) };
    }
    Some(b)
}
/// The picture in a file, or as much of it as there is if it ends too early or
/// has a mistake in it. The rest is clear then.
fn decode_all(decoder: impl image::ImageDecoder, bytes: &[u8]) -> Option<image::DynamicImage> {
    use image::{ColorType, DynamicImage as D, ImageBuffer as B};
    let ((w, h), kind) = (decoder.dimensions(), decoder.color_type());
    let mut data = vec![0u8; usize::try_from(decoder.total_bytes()).ok()?];
    let whole = decoder.read_image(&mut data).is_ok();
    let begun = match bytes {
        [b'G', b'I', b'F', ..] => has_gif_picture(bytes),
        [0x89, b'P', b'N', b'G', ..] | [0xff, 0xd8, ..] => true,
        _ => false,
    };
    if !whole && !begun {
        return None;
    }
    // The rows that are not there. Black ones just before them can't be told apart.
    let rows = if whole || bytes[0] != 0x89 { h } else {
        let row = (data.len() / h.max(1) as usize).max(1);
        data.iter().rposition(|&b| b != 0).map_or(0, |i| (i / row + 1) as u32)
    };
    let wide = |d: &[u8]| d.as_chunks::<2>().0.iter().map(|b| u16::from_ne_bytes(*b)).collect::<Vec<_>>();
    let all = match kind {
        ColorType::L8 => D::ImageLuma8(B::from_raw(w, h, data)?),
        ColorType::La8 => D::ImageLumaA8(B::from_raw(w, h, data)?),
        ColorType::Rgb8 => D::ImageRgb8(B::from_raw(w, h, data)?),
        ColorType::Rgba8 => D::ImageRgba8(B::from_raw(w, h, data)?),
        ColorType::L16 => D::ImageLuma16(B::from_raw(w, h, wide(&data))?),
        ColorType::La16 => D::ImageLumaA16(B::from_raw(w, h, wide(&data))?),
        ColorType::Rgb16 => D::ImageRgb16(B::from_raw(w, h, wide(&data))?),
        ColorType::Rgba16 => D::ImageRgba16(B::from_raw(w, h, wide(&data))?),
        _ => return None,
    };
    if rows == h {
        return Some(all);
    }
    let mut all = all.into_rgba8();
    all.enumerate_rows_mut().skip(rows as usize).flat_map(|r| r.1).for_each(|p| p.2 .0 = [0; 4]);
    Some(D::ImageRgba8(all))
}
/// Whether a GIF file gets as far as its first picture.
fn has_gif_picture(b: &[u8]) -> bool {
    let table = |flags: u8| if flags & 0x80 != 0 { 6usize << (flags & 7) } else { 0 };
    let Some(&flags) = b.get(10) else { return false };
    let mut at = 13 + table(flags);
    while b.get(at) == Some(&0x21) {
        at += 2;
        while let Some(&n) = b.get(at) {
            at += n as usize + 1;
            if n == 0 {
                break;
            }
        }
    }
    b.get(at) == Some(&0x2c) && b.len() >= at + 10
}
type Decoded = (image::RgbaImage, Option<image::metadata::Orientation>, Vec<u8>, (f32, f32), bool);
/// The pixels of a file, how they were turned, its notes, and its size before
/// it was turned. The last tells whether it has more colours than sRGB.
fn decode_rgba(bytes: &[u8], space: Space) -> Option<Decoded> {
    if avif::is(bytes) {
        let (raw, turned) = if avif::stays(bytes) { avif::still(bytes).map(|s| (s.raw, s.turned))? } else { (avif::sequence(bytes)?.0.into_iter().next()?.0, 1) };
        let (w, h) = raw.size;
        let mut img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w as u32, h as u32, raw.rgba((0, 0, w, h))?.into_flattened())?);
        let o = image::metadata::Orientation::from_exif(turned)?;
        img.apply_orientation(o);
        return Some((img.into_rgba8(), Some(o), Vec::new(), (w as f32, h as f32), false));
    }
    if is_jxl(bytes) {
        let img = decode_jxl(bytes)?;
        let size = (img.width() as f32, img.height() as f32);
        return Some((img, None, Vec::new(), size, false));
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let exif = image::ImageDecoder::exif_metadata(&mut decoder).ok().flatten().unwrap_or_default();
    let profile = image::ImageDecoder::icc_profile(&mut decoder).ok().flatten();
    let inks = profile.as_ref().and_then(|p| crate::icc::Inks::read(p));
    let profile = profile.and_then(|p| crate::icc::Profile::read(&p)).filter(|p| !p.is_plain());
    let orientation = image::ImageDecoder::orientation(&mut decoder).ok();
    let printed = inks.and_then(|i| decode_inks(bytes, &i, space));
    let known = profile.is_some() || printed.is_some();
    let mut img = match printed {
        Some(img) => image::DynamicImage::ImageRgba8(img),
        None => decode_all(decoder, bytes)?,
    };
    let size = (img.width() as f32, img.height() as f32);
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let mut img = img.into_rgba8();
    if let Some(p) = &profile {
        p.convert(&mut img, space);
    } else if space == Space::DisplayP3 && !known {
        let change = rustium_paint::spaces::Change::new(Space::Srgb, space);
        for p in img.as_chunks_mut::<4>().0 {
            let c = change.pixel([p[0], p[1], p[2], 255]);
            p[..3].copy_from_slice(&c[..3]);
        }
    }
    Some((img, orientation, exif, size, known))
}
/// A JPEG file for printing, with the colours that its profile gives to the inks.
fn decode_inks(bytes: &[u8], inks: &crate::icc::Inks, space: Space) -> Option<image::RgbaImage> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().set_max_width(16384).set_max_height(16384).jpeg_set_out_colorspace(ColorSpace::CMYK);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let raw = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    image::RgbaImage::from_raw(w as u32, h as u32, inks.convert(&raw, space))
}
/// Whether it is a JPEG XL file, either plain or in boxes.
fn is_jxl(b: &[u8]) -> bool {
    b.starts_with(&[0xff, 0x0a]) || b.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n")
}
fn decode_jxl(b: &[u8]) -> Option<image::RgbaImage> {
    use jxl_oxide::{EnumColourEncoding, JxlImage, RenderingIntent};
    let mut img = JxlImage::builder().read(std::io::Cursor::new(b)).ok()?;
    if img.width() > 16384 || img.height() > 16384 {
        return None;
    }
    img.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    let all = img.render_frame(0).ok()?.image_all_channels();
    let byte = |v: &f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let out = all.buf().chunks_exact(all.channels()).flat_map(|p| match p {
        [g] => [byte(g), byte(g), byte(g), 255],
        [g, a] => [byte(g), byte(g), byte(g), byte(a)],
        [r, g, b] => [byte(r), byte(g), byte(b), 255],
        [r, g, b, a, ..] => [byte(r), byte(g), byte(b), byte(a)],
        [] => [0; 4],
    });
    image::RgbaImage::from_raw(all.width() as u32, all.height() as u32, out.collect())
}
/// Whether at least the beginning of a picture can be read: its size.
pub(crate) fn image_head(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}
/// The size in CSS pixels that the notes in a photo give it: both its
/// resolution and its size must say so (HTML Standard, "density-corrected
/// natural size").
fn own_size(exif: &[u8], width: f32, height: f32) -> Option<(f32, f32)> {
    let little = exif.starts_with(b"II");
    let short = |at: usize| exif.get(at..at + 2).map(|b| [b[0], b[1]]).map(|b| if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) } as u32);
    let long = |at: usize| exif.get(at..at + 4).map(|b| [b[0], b[1], b[2], b[3]]).map(|b| if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) });
    let find = |list: usize, tag: u32| (0..short(list)? as usize).map(|i| list + 2 + 12 * i).find(|&at| short(at) == Some(tag));
    let value = |at: usize| match short(at + 2)? {
        3 => short(at + 8).map(|v| v as f32),
        4 => long(at + 8).map(|v| v as f32),
        5 => {
            let at = long(at + 8)? as usize;
            Some(long(at)? as f32 / long(at + 4)? as f32)
        }
        _ => None,
    };
    let first = long(4)? as usize;
    let more = long(find(first, 0x8769)? + 8)? as usize;
    if value(find(first, 0x0128)?)? != 2.0 {
        return None;
    }
    let (x, y) = (value(find(first, 0x011a)?)?, value(find(first, 0x011b)?)?);
    let (w, h) = (value(find(more, 0xa002)?)?, value(find(more, 0xa003)?)?);
    let fits = |own: f32, pixels: f32, dots: f32| own > 0.0 && own == (pixels * 72.0 / dots).round();
    (fits(w, width, x) && fits(h, height, y)).then_some((w, h))
}
