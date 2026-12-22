//! Background loading: worker threads that fetch URLs and decode images.

use rustium_net::{mime_essence, Client, Request, Response, Socket, SocketEvent};
use rustium_paint::Bitmap;
use rustium_url::Url;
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
    /// A script, by its number in the page.
    Script(u32),
    /// A request of a script, by its number.
    Fetch(u32),
    /// A connection of a script, by its number.
    Socket(u32),
    /// A style sheet, by its slot in the page.
    Sheet(usize),
    /// An image, by the URL the page uses for it.
    Image(String),
    /// A web font, by its absolute URL.
    Font(String),
    Icon,
}

pub struct Job {
    pub load: LoadId,
    pub kind: Kind,
    pub url: Url,
    pub request: Request,
}

pub enum Payload {
    Response(Response),
    Image(Bitmap),
    /// Unpacked OpenType data.
    Font(Vec<u8>),
    Socket(SocketEvent),
}

pub struct Reply {
    pub load: LoadId,
    pub kind: Kind,
    pub result: Result<Payload, String>,
}

type Deliver = Arc<dyn Fn(Reply) + Send + Sync>;

pub struct Fetcher {
    jobs: Sender<Job>,
    deliver: Deliver,
    pub client: Arc<Client>,
}

const WORKERS: usize = 12;

impl Fetcher {
    /// Starts the workers. `deliver` is called on them with each result.
    pub fn new(deliver: impl Fn(Reply) + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let client = Arc::new(Client::new());
        let deliver: Deliver = Arc::new(deliver);
        for _ in 0..WORKERS {
            let (rx, client, deliver) = (rx.clone(), client.clone(), deliver.clone());
            let work = move || {
                while let Some(job) = next(&rx) {
                    let result = run(&client, &job);
                    deliver(Reply { load: job.load, kind: job.kind, result });
                }
            };
            // SVG images are laid out here, which can recurse deeply.
            let spawned = std::thread::Builder::new().name("fetch".into()).stack_size(32 << 20).spawn(work);
            spawned.expect("failed to start a worker thread");
        }
        Fetcher { jobs: tx, deliver, client }
    }

    /// Delivers something that is known already like any other result.
    pub fn answer(&self, r: Reply) {
        (self.deliver)(r);
    }

    /// Opens a WebSocket, whose events come as replies.
    pub fn connect(&self, load: LoadId, id: u32, url: Url, protocols: Vec<String>, origin: String) -> Socket {
        let deliver = self.deliver.clone();
        Socket::open(self.client.clone(), url, protocols, origin, move |e| {
            deliver(Reply { load, kind: Kind::Socket(id), result: Ok(Payload::Socket(e)) });
        })
    }

    pub fn send(&self, job: Job) {
        // Workers only stop when the program exits.
        let _ = self.jobs.send(job);
    }
}

fn next(rx: &Mutex<Receiver<Job>>) -> Option<Job> {
    rx.lock().unwrap_or_else(|e| e.into_inner()).recv().ok()
}

fn run(client: &Client, job: &Job) -> Result<Payload, String> {
    let r = client.fetch(&job.url, &job.request).map_err(|e| e.to_string())?;
    match job.kind {
        Kind::Document | Kind::Fetch(_) | Kind::Socket(_) => Ok(Payload::Response(r)),
        _ if r.status >= 400 => Err(format!("HTTP status {}", r.status)),
        Kind::Sheet(_) | Kind::Script(_) | Kind::Preload(_) => Ok(Payload::Response(r)),
        Kind::Font(_) => {
            let font = std::panic::catch_unwind(|| rustium_layout::woff::unpack(&r.body));
            font.unwrap_or(None).map(Payload::Font).ok_or_else(|| "unsupported font".to_string())
        }
        Kind::Image(_) | Kind::Icon => {
            // A malformed image must not take the worker down with it.
            let decoded = std::panic::catch_unwind(|| decode_image(&r.body, r.content_type()));
            decoded.unwrap_or(None).map(Payload::Image).ok_or_else(|| "unsupported image".to_string())
        }
    }
}

/// Decodes an image, trusting its content over the declared type.
pub fn decode_image(bytes: &[u8], content_type: &str) -> Option<Bitmap> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    if mime_essence(content_type) == "image/svg+xml" || start.contains("<svg") {
        return rustium_paint::render_svg(&rustium_net::decode_xml(bytes, content_type).0, 512.0);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).ok();
    let mut img = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let rgba = img.into_rgba8();
    Some(Bitmap::from_rgba(rgba.width(), rgba.height(), &rgba))
}
