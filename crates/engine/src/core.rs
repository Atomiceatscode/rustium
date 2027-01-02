//! A loaded page: its document, resources and layout.

use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::mutate::{LiveIterator, LiveRange, Observer};
use crate::policy::{self, Asker, Csp, Inline, Rules, Use, Violation, Violations};
use crate::sheets::Slot;
use crate::{forms, images, webfonts::PageFonts};
use rustium_css::style::{ContentItem, Display, Image, Overflow, BOTTOM, LEFT, RIGHT, TOP, WritingMode};
use rustium_css::selector::state::VALIDITY;
use rustium_css::{Feature, MatchContext, PseudoElement, StyleTree, Stylesheet, Stylist, Viewport};
use rustium_dom::{Document, Element, NodeId};
use rustium_html::{Options, Step, TreeBuilder};
use rustium_layout::{marks, TextRun, layout_document, Scrollbars, FontContext, Fragment, FragmentKind, PageUnits};
use rustium_net::{decode_sheet, mime_essence, Guard, Place, ReferrerPolicy, Request, Response};
use rustium_paint::{along_run, part_of, run_length, run_piece, place_in,
    content_area, hit_test, space_below, Bar, Space, paint, Bitmap, Canvas, Hit, Rect, Resources, Scene, Scroll,
};
use rustium_url::Url;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use crate::saved::Log;

/// What the pages of a browser have in common.
pub struct Shared {
    pub fonts: RefCell<FontContext>,
    pub fetcher: Fetcher,
    /// Whether pages may run scripts.
    pub scripting: Cell<bool>,
    /// Whether they may open windows although the user has done nothing.
    pub popups: Cell<bool>,
    /// `localStorage` by origin.
    local: RefCell<HashMap<String, Rc<RefCell<Storage>>>>,
    session: RefCell<HashMap<String, Rc<RefCell<Storage>>>>,
    /// The latest changes of these, for documents that listen, and how many
    /// there have been.
    changes: RefCell<VecDeque<Rc<StorageChange>>>,
    changed: Cell<u64>,
    /// How many of `cleared` are known here.
    cleared: Cell<usize>,
    /// The last number given to something.
    last: Cell<u64>,
    /// How wide scroll bars are.
    pub scrollbar: Cell<f32>,
}
pub type Env = Rc<Shared>;

/// The storages that were cleared by responses since the program started.
pub(crate) fn cleared() -> std::sync::MutexGuard<'static, Vec<String>> {
    static ALL: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where an environment begins to count. Loads have different numbers in the
/// whole program.
fn first_number() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    (LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1) << 32
}

impl Shared {
    pub fn new(fetcher: Fetcher) -> Env {
        Rc::new(Shared { fonts: RefCell::new(FontContext::new()), fetcher, scripting: Cell::new(true), popups: Cell::new(true), scrollbar: Cell::new(15.0), local: RefCell::default(), session: RefCell::default(), changes: RefCell::default(), changed: Cell::new(0), cleared: Cell::new(cleared().len()), last: Cell::new(first_number()) })
    }
    /// Empties the areas that sites want to be empty.
    fn sweep(&self) {
        let new = cleared().get(self.cleared.get()..).unwrap_or_default().to_vec();
        self.cleared.set(self.cleared.get() + new.len());
        for place in new {
            self.local.borrow_mut().entry(place.clone()).or_insert_with(|| Rc::new(RefCell::new(Storage::saved(&place)))).borrow_mut().clear();
            if let Some(s) = self.session.borrow().get(&place) {
                s.borrow_mut().clear();
            }
        }
    }
    fn next(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }
    /// A number for the requests of a frame, unlike those of the browser.
    pub fn new_load(&self) -> LoadId {
        LoadId(self.next())
    }
    /// An origin that is like no other.
    pub(crate) fn opaque_origin(&self) -> String {
        format!("null {}", self.next())
    }
    fn origin_of(&self, url: &Url) -> String {
        Some(url.origin()).filter(|o| o != "null").unwrap_or_else(|| self.opaque_origin())
    }
}

/// A change that a document has made to a storage area. No key stands for all.
pub(crate) struct StorageChange {
    by: LoadId,
    area: String,
    pub local: bool,
    pub key: Option<String>,
    pub old: Option<String>,
    pub new: Option<String>,
    pub url: String,
}

/// What `localStorage` or `sessionStorage` holds.
#[derive(Default)]
pub(crate) struct Storage {
    pub items: Vec<(String, String)>,
    log: Option<Log>,
}

/// A number that no other page has.
fn nonce() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(std::time::Instant::now())
}

/// The name of the storage of an origin inside of documents of some sites.
pub(crate) fn partitioned(origin: &str, around: &[String]) -> String {
    let site = Url::parse(origin).map_or(String::new(), |u| rustium_net::site(&u));
    match around.last().filter(|_| !origin.starts_with("null") && around.iter().any(|a| *a != site)) {
        Some(top) => format!("{origin}^{top}"),
        None => origin.to_string(),
    }
}

impl Storage {
    /// What an origin has stored earlier.
    fn saved(origin: &str) -> Storage {
        let mut s = Storage::default();
        // A key without a value is gone, and so is everything without a key.
        let Some((log, all)) = Log::open::<(Option<String>, Option<String>)>(format!("local\t{origin}")) else { return s };
        for change in all {
            match change {
                (Some(k), Some(v)) => drop(s.set(k, v)),
                (Some(k), None) => s.remove(&k),
                _ => s.clear(),
            }
        }
        s.log = Some(log);
        s
    }
    fn note(&mut self, key: Option<&str>, value: Option<&str>) {
        let all = &self.items;
        let whole = || all.iter().map(|(k, v)| rustium_gate::pack(&(Some(k.clone()), Some(v.clone())))).collect();
        if let Some(l) = &mut self.log {
            l.add(&(key.map(str::to_string), value.map(str::to_string)), whole);
        }
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.items.iter().find(|i| i.0 == key).map(|i| i.1.as_str())
    }
    /// Returns false if there is no room for it.
    pub fn set(&mut self, key: String, value: String) -> bool {
        const QUOTA: usize = 5 << 20;
        let used: usize = self.items.iter().filter(|i| i.0 != key).map(|i| i.0.len() + i.1.len()).sum();
        if used + key.len() + value.len() > QUOTA {
            return false;
        }
        let place = self.items.iter().position(|i| i.0 == key);
        if place.is_some_and(|i| self.items[i].1 == value) {
            return true;
        }
        let i = place.unwrap_or(self.items.len());
        match place {
            Some(i) => self.items[i].1 = value,
            None => self.items.push((key, value)),
        }
        if self.log.is_some() {
            let (k, v) = self.items[i].clone();
            self.note(Some(&k), Some(&v));
        }
        true
    }
    pub fn remove(&mut self, key: &str) {
        let n = self.items.len();
        self.items.retain(|i| i.0 != key);
        if self.items.len() != n {
            self.note(Some(key), None);
        }
    }
    pub fn clear(&mut self) {
        self.items.clear();
        self.note(None, None);
    }
}

/// The text of a document that is about to be parsed.
pub struct Markup {
    pub text: String,
    pub mime: String,
    pub charset: &'static str,
    /// What the response says about what the document may do.
    pub(crate) rules: Rules,
}

impl Markup {
    pub fn html(text: impl Into<String>) -> Markup {
        Markup { text: text.into(), mime: "text/html".into(), charset: "UTF-8", rules: Rules::default() }
    }
    fn is_xml(&self) -> bool {
        is_xml(&self.mime)
    }
}
pub(crate) fn is_xml(mime: &str) -> bool {
    matches!(mime, "text/xml" | "application/xml") || mime.ends_with("+xml")
}

/// What is known about a document besides its nodes.
#[derive(Clone)]
pub(crate) struct DocInfo {
    pub mime: String,
    pub charset: &'static str,
    /// Its address, if it is not the one that is shown.
    pub url: Option<String>,
    pub quirks: bool,
}

impl Default for DocInfo {
    fn default() -> DocInfo {
        DocInfo { mime: "text/html".into(), charset: "UTF-8", url: None, quirks: false }
    }
}

pub(crate) enum Parser {
    Html(Box<TreeBuilder>),
    Xml(Box<rustium_html::xml::Feed>),
}

impl Parser {
    /// What HTML is read from, which scripts can add to.
    pub fn input(&mut self) -> Option<&mut rustium_html::tokenizer::Tokenizer> {
        match self {
            Parser::Html(p) => Some(p.input()),
            Parser::Xml(_) => None,
        }
    }
}

/// How a request treats other origins: not at all, or by the rules of CORS
/// with cookies for everyone, for the own origin or for no one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Cors {
    #[default]
    No,
    Include,
    SameOrigin,
    Omit,
}

impl Cors {
    /// What a `crossorigin` attribute asks for.
    pub fn from_attr(v: Option<&str>) -> Cors {
        match v {
            None => Cors::No,
            Some(v) if v.eq_ignore_ascii_case("use-credentials") => Cors::Include,
            Some(_) => Cors::SameOrigin,
        }
    }
    /// The same for modules, which always go by the rules.
    pub fn of_module(v: Option<&str>) -> Cors {
        match Cors::from_attr(v) {
            Cors::No => Cors::SameOrigin,
            c => c,
        }
    }
}

/// How much work is needed before the next frame.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Dirty {
    Clean,
    Layout,
    /// Some elements have to be styled again.
    Some,
    Style,
    Sheets,
}

/// What a page asks the browser to do.
#[derive(Debug)]
pub enum Action {
    /// Goes to another document, in place of the current history entry if
    /// `replace` is set.
    Navigate { url: Url, request: Request, replace: bool },
    OpenTab(Url),
    /// A script has opened a window, see `Page::within`.
    Popup(u32),
    /// The page changed its own address.
    /// `state` is the step in the history of the page, see `Page::restore`.
    SetUrl { url: Url, replace: bool, state: u32 },
    /// Moves through the history.
    Go(i32),
    Reload,
    Close,
    /// Puts text on the clipboard.
    Copy(String),
    /// Fetches a file for the user. The name can be empty.
    Download { url: Url, name: String },
    /// Keeps a file for the user that is there already.
    Save { url: Url, name: String, body: Vec<u8> },
    /// Shows nothing but the page, or no longer.
    Fullscreen(bool),
}

impl Action {
    pub fn navigate(url: Url, request: Request) -> Action {
        Action::Navigate { url, request, replace: false }
    }
}

/// An image that the page has asked for, by the URL it uses.
#[derive(Default)]
pub(crate) struct ImageState {
    /// `Some(false)` is a failure.
    pub loaded: Option<bool>,
    /// When it was there.
    pub when: Option<std::time::Instant>,
    /// Elements that want to know when it is there.
    pub waiting: Vec<NodeId>,
    pub cors: Cors,
    /// Whether scripts may read it.
    pub clean: bool,
}

/// Something that the parser will come to.
pub(crate) struct Coming {
    url: Url,
    cors: Cors,
    script: bool,
    asker: Asker,
    policy: Option<ReferrerPolicy>,
}
/// Whether a `<meta>` changes what may be loaded, or how.
fn brings_policy(e: &Element) -> bool {
    e.attr("content").is_some()
        && (e.attr("name").is_some_and(|m| m.eq_ignore_ascii_case("referrer"))
            || e.attr("http-equiv").is_some_and(|h| ["content-security-policy", "accept-ch", "delegate-ch"].iter().any(|w| h.eq_ignore_ascii_case(w))))
}
/// What policies want to know about an element.
fn asker_from(e: &Element, node: Option<NodeId>, parser_inserted: bool) -> Asker {
    let mut nonce = e.state.nonce.as_deref().or(e.attr("nonce")).unwrap_or("").trim().to_string();
    // Markup that was broken into must not count.
    let odd = |s: &str| ["<script", "<style", "<link"].iter().any(|t| s.to_ascii_lowercase().contains(t));
    if e.attrs.iter().any(|a| odd(&a.name) || odd(&a.value)) {
        nonce.clear();
    }
    Asker { node, nonce, parser_inserted, integrity: e.attr("integrity").unwrap_or("").to_string(), ..Default::default() }
}
/// A script or style sheet requested before the parser got to it.
pub(crate) enum Preload {
    Pending(Vec<Kind>),
    Done(Result<Response, String>),
}

thread_local! {
    static TIMES: Cell<(f64, f64)> = const { Cell::new((0.0, 0.0)) };
}
/// How many milliseconds styling and layout have taken so far.
pub(crate) fn times() -> (f64, f64) {
    TIMES.get()
}

/// Something to do once no script is running.
pub(crate) enum Task {
    /// Fires a simple event at a node, or at the window.
    Event { target: Option<NodeId>, kind: &'static str, bubbles: bool },
    /// The window has got (`focus`) or lost (`blur`) the focus.
    Focus(&'static str),
    /// Tells what the page or a box in it rests at.
    Snap { at: Option<NodeId>, kind: &'static str, block: Option<NodeId>, inline: Option<NodeId> },
    /// Opens what hides the element that the address points at.
    Reveal,
    /// Tells that something was against a policy.
    Violation(Box<Violation>, Option<(String, u32, u32)>),
    /// Goes where a form wants to, whose element this is.
    Submit(Box<Submission>),
    /// Decides what an `<object>` or `<embed>` shows.
    Hold(NodeId),
    /// Runs a `javascript:` address in a frame. The flag is for its first one.
    Run(NodeId, Url, bool),
    /// Runs such an address in the document itself.
    Code(Url),
}
pub(crate) struct Submission {
    pub form: NodeId,
    pub target: String,
    pub rel: String,
    pub url: Url,
    pub request: Request,
    pub reason: crate::js::frames::Reason,
}

/// Work for scripts that a change of the document has caused.
#[derive(Debug, Clone)]
pub(crate) enum After {
    /// A frame has other margins for what is in it.
    Margins(NodeId),
    /// A script element that may be ready to run.
    Script(NodeId),
    /// The element has an attribute with the code of an event handler.
    Handler(NodeId, String),
    /// A custom element has something to react to.
    React(NodeId),
    /// The records of mutation observers are waiting.
    Observers,
    /// An `<iframe>` that is new or has a new address, or that is gone.
    Frame(NodeId),
    FrameGone(NodeId),
    /// A `<link>` that may load something ahead is new, or was changed.
    Ahead(NodeId, bool),
    /// Something about a `<video>` or `<audio>` has changed.
    Media(NodeId, &'static str),
    /// The `open` attribute of a `<details>` has come or gone, or it is new
    /// and open.
    Details(NodeId, bool),
    /// Something above the page is gone, or a popover may be of another kind.
    Layer(NodeId, bool),
    /// An option or `<selectedcontent>` has arrived, or something about the
    /// options of a select may have changed.
    Options(NodeId),
    /// The same, but the change shows a little later.
    OptionsLater(NodeId),
    /// An element waits for coming near the viewport before it loads.
    Lazy(NodeId),
    /// It does not wait any longer.
    Wake(NodeId),
    /// Something that an `<img>` goes by was changed by a script.
    Image(NodeId),
    /// An image is there, or another one is wanted, and `decode()` was called.
    Decoded(NodeId),
}

pub struct Core {
    pub env: Env,
    pub url: Url,
    pub doc: Document,
    pub(crate) base: Url,
    /// The address that the page came with.
    pub(crate) born: Url,
    /// The base URL of the document around it, for those without an address.
    pub(crate) fallback_base: Option<Url>,
    pub(crate) origin: String,
    /// What the document may do, and who is waiting to be told what was not.
    pub(crate) rules: Rules,
    pub(crate) violations: Violations,
    /// The element that the next request is for.
    pub(crate) asker: Asker,
    pub(crate) asker_policy: Option<ReferrerPolicy>,
    /// The script that asks, whose address is the referrer.
    pub(crate) asker_from: Option<Url>,
    /// The page that an empty document comes from.
    pub(crate) creator: Option<Url>,
    /// The origins of the documents around it.
    pub(crate) ancestors: Vec<String>,
    /// The sites of these. That of the page has a `!` and a number after it
    /// in frames without credentials, which are kept apart from all else.
    pub(crate) around: Vec<String>,
    /// The number of the page.
    pub(crate) nonce: u64,
    /// For a worker: its page is safe.
    pub(crate) strict: bool,
    pub(crate) status: u16,
    /// The object for styles is changing an attribute.
    pub(crate) by_cssom: bool,
    /// Where the script stands that does something now, if that matters.
    pub(crate) at: Option<(String, u32, u32)>,
    /// What links said the last time, who waits for things that load ahead,
    /// and the requests that `load` does not wait for.
    pub(crate) links: HashMap<NodeId, crate::ahead::Link>,
    pub(crate) waiting: Vec<crate::ahead::Waiting>,
    pub(crate) aside: Vec<Kind>,
    /// The script that is asked for next has time, and when the document
    /// before was told to go.
    pub(crate) lazy: bool,
    pub(crate) unloaded: Option<(std::time::Instant, std::time::Instant)>,
    /// The images that have a `srcset` or are in a `<picture>`.
    pub(crate) choosing: Vec<NodeId>,
    /// The viewport is not what it was when they were chosen.
    pub(crate) refitted: bool,
    /// Which way things were last scrolled by some amount, across and down.
    pub(crate) ways: HashMap<Option<NodeId>, [f32; 2]>,
    /// Whether queries about scrolling may have another answer.
    pub(crate) states_due: bool,
    /// Elements that show something else once they are displayed.
    pub(crate) holders: Vec<NodeId>,
    /// All of the document can be edited (`designMode`).
    pub(crate) design: bool,
    /// What can be taken back in text fields.
    pub(crate) histories: HashMap<NodeId, crate::interact::FieldHistory>,
    /// The sizes that drawings in frames have by themselves.
    pub(crate) framed: HashMap<NodeId, rustium_layout::Outline>,
    /// The element with `loading=lazy` that has come near the viewport.
    pub(crate) waking: Option<NodeId>,
    /// What the next requests are because of, if not of what they are for.
    pub(crate) because: Option<&'static str>,
    /// The text that trusted code has given to scripts.
    pub(crate) trusted_text: HashMap<NodeId, String>,
    /// Requests of style sheets come from their own addresses.
    pub(crate) url_from: HashMap<String, (Url, ReferrerPolicy)>,
    pub(crate) sheet_policy: ReferrerPolicy,
    /// See `Tokenizer::line`.
    pub(crate) line: (usize, u32),
    /// The name of the window.
    pub(crate) name: String,
    pub(crate) frames: crate::js::Frames,
    /// The document node and its mode while another realm is current.
    pub(crate) view: (NodeId, rustium_dom::QuirksMode),
    /// And what the shared nodes know about its view transition.
    pub(crate) crossed: (Option<NodeId>, Option<Vec<Rc<str>>>),
    pub(crate) load: LoadId,
    pub(crate) parser: Option<Parser>,
    /// Scripts run on this page.
    pub(crate) scripting: bool,
    pub(crate) slots: Vec<Slot>,
    /// Style sheets by the element that they come from.
    pub(crate) sheet_of: HashMap<NodeId, usize>,
    /// The title of those that apply, among those with titles.
    pub(crate) preferred_set: Option<String>,
    /// Shadow trees with other sheets than the stylist knows of.
    pub(crate) resheeted: HashSet<NodeId>,
    /// Sheets of `<style>` elements by their text and base address.
    pub(crate) parsed: HashMap<(Rc<str>, String), std::rc::Weak<Stylesheet>>,
    /// Constructed sheets that a document or shadow root uses.
    pub(crate) adopted: HashMap<NodeId, Vec<usize>>,
    pub(crate) images: HashMap<String, ImageState>,
    /// Elements that ask for the focus, in the order that they came.
    pub(crate) autofocus: Vec<NodeId>,
    /// Buttons for permissions that have just come to the page.
    pub(crate) askers: Vec<NodeId>,
    /// Forms that are asking whether they may be sent, or reset.
    pub(crate) submitting: Vec<NodeId>,
    /// Where Tab goes on from if nothing has the focus.
    pub(crate) start_at: Option<NodeId>,
    pub(crate) activation: Option<crate::js::frames::Activation>,
    /// How many of them there have been.
    pub(crate) activations: u64,
    /// How many changes of storage areas the document knows of.
    storage_seen: u64,
    pub(crate) resetting: Vec<NodeId>,
    /// What has been typed to find an option, when that was and in which
    /// select.
    pub(crate) typing: (String, Option<(std::time::Instant, NodeId)>),
    /// Names that the controls of forms have been found by.
    pub(crate) past_names: HashMap<(NodeId, String), NodeId>,
    /// A script has moved the focus in a way that settles where it goes.
    pub(crate) no_autofocus: bool,
    pub(crate) focus_moves: u32,
    /// Whether scripts take care of scrolling when the user goes back.
    pub(crate) keeps_scroll: bool,
    /// How far the document was scrolled when it was last here.
    pub(crate) back_to: Option<(f32, f32)>,
    /// The addresses of other documents that have been asked for.
    pub(crate) externals: HashSet<String>,
    /// What scripts have drawn, by canvas element.
    pub(crate) canvases: HashMap<NodeId, Rc<crate::js::Surface>>,
    /// Players of sound and video, by number.
    pub(crate) media: HashMap<u32, crate::js::Media>,
    pub(crate) capture: crate::js::capture::Capture,
    pub(crate) codecs: crate::js::codecs::Codecs,
    pub(crate) calls: crate::js::rtc::Calls,
    pub(crate) gpu: crate::js::gpu::Gpu,
    pub(crate) device: crate::js::device::Device,
    pub(crate) locks: crate::js::locks::Mine,
    /// Names of cookies that have changed.
    pub(crate) files: crate::files::Mine,
    pub(crate) cookie_news: std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>,
    /// Some canvas was drawn on since the last frame.
    pub(crate) canvas_changed: bool,
    /// The page as it was drawn last.
    drawn: rustium_paint::Drawn,
    pub(crate) preloads: HashMap<String, Preload>,
    /// What the last styling has looked at, if that is not everything.
    pub(crate) just_styled: Option<HashSet<NodeId>>,
    /// What the page will want, with a gap for each policy to be read before.
    coming: VecDeque<Option<Coming>>,
    pub(crate) pending_sheets: usize,
    /// Requests that delay the `load` event.
    pub(crate) pending: usize,
    /// Requests that do not.
    pub(crate) background: usize,
    pub(crate) web_fonts: PageFonts,
    /// Computed styles depend on font metrics.
    /// A font has come or gone, and with it the sizes of its glyphs.
    pub(crate) refonted: bool,
    /// The same of a style that a script has asked for.
    pub(crate) font_units_told: std::cell::Cell<bool>,
    pub(crate) stylist: Option<Stylist>,
    /// Whether that has the rules for MathML.
    knows_math: bool,
    pub(crate) styles: StyleTree,
    /// The styles for layout, if there is any `zoom`.
    pub(crate) zoomed: Option<StyleTree>,
    /// How things were scrolled when timelines were looked at, and which
    /// layout there was.
    /// What the next layout can use of the last one.
    pub(crate) kept: rustium_layout::Kept,
    /// The layout with which style sheets got their timelines.
    pub(crate) guided_by: u64,
    /// Where elements were scrolled to that cannot be scrolled now.
    still: HashMap<NodeId, (f32, f32)>,
    pub(crate) sampled: Option<((f32, f32), HashMap<NodeId, (f32, f32)>, u64)>,
    /// The styles before the last change, if they depend on the layout.
    pub(crate) styles_before: StyleTree,
    pub(crate) layout: Option<Fragment>,
    pub(crate) dirty: Dirty,
    /// Whether more than styles may have changed since the last layout.
    pub(crate) unsettled: bool,
    /// What animations have shown or hidden is being styled.
    flipping: bool,
    /// What `Dirty::Some` is about.
    pub(crate) touched: rustium_css::Touched,
    pub(crate) motion: crate::motion::Motion,
    pub(crate) res: Resources,
    pub scroll: Scroll,
    pub(crate) bars: Scrollbars,
    pub(crate) found: crate::skipping::Found,
    /// The boxes that others give a place.
    pub(crate) placed: Vec<rustium_layout::Placed>,
    /// The frame that this is in has no box, so that nothing here has one.
    pub(crate) boxless: bool,
    page_bars: [f32; 2],
    /// The boxes of shapes in SVG images, for one generation of the layout.
    pub(crate) shapes: Option<(u64, HashMap<NodeId, HashMap<NodeId, Rect>>)>,
    /// What is scrolling bit by bit.
    pub(crate) glides: crate::glide::Glides,
    pub(crate) snaps: crate::snap::Snaps,
    pub(crate) carousel: crate::carousel::Carousel,
    /// A frame that must not have scroll bars.
    pub(crate) no_bars: bool,
    /// Whether there are boxes that stay in sight.
    has_sticky: bool,
    /// The scroll bar that is dragged, where from, and the position then.
    pub(crate) grabbed: Option<(Bar, (f32, f32), f32)>,
    pub(crate) viewport: Viewport,
    pub(crate) hovered: Vec<NodeId>,
    pub(crate) active: Vec<NodeId>,
    pub(crate) focused: Option<NodeId>,
    pub(crate) focus_visible: bool,
    /// The focus has come from the pointer once.
    pub(crate) pointed: bool,
    /// Whether the last thing that the user has used was the pointer.
    pub(crate) by_pointer: bool,
    /// Whether the focus that comes next is shown, if that is known.
    pub(crate) focus_look: Option<bool>,
    pub(crate) target: Option<NodeId>,
    /// Scroll to the URL's fragment once the page has a layout.
    pub(crate) seek_fragment: bool,
    /// Requests to the browser that it has not seen yet.
    pub actions: Vec<Action>,
    pub(crate) tasks: VecDeque<Task>,
    pub(crate) after: VecDeque<After>,
    pub(crate) observers: BTreeMap<u32, Observer>,
    pub(crate) ranges: Vec<Weak<LiveRange>>,
    /// The open list of a select.
    pub(crate) popup: Option<crate::popup::Popup>,
    pub(crate) mirrors: crate::picker::Mirrors,
    pub(crate) transition: crate::transition::Transition,
    /// Those of elements other than the document element.
    pub(crate) scoped: Vec<crate::transition::Transition>,
    /// `moveBefore()` is at work.
    pub(crate) moving: bool,
    /// Changes are not noted for mutation observers.
    pub(crate) unrecorded: bool,
    /// What the user or a script has selected.
    pub(crate) selected: Option<Rc<LiveRange>>,
    /// The highlights of the page, the topmost last.
    pub(crate) highlights: Vec<crate::highlight::Highlight>,
    /// The text that the address points at.
    pub(crate) pointed_at: crate::pointed::Pointed,
    /// An element that was looked for but that is hidden until then.
    pub(crate) veiled: Option<NodeId>,
    /// Animations of SVG.
    pub(crate) smil: crate::smil::Smil,
    pub(crate) unveiling: bool,
    pub(crate) iterators: Vec<Weak<LiveIterator>>,
    /// The documents of nodes outside any tree, where that is not the page's.
    pub(crate) owners: HashMap<NodeId, NodeId>,
    pub(crate) documents: HashMap<NodeId, DocInfo>,
    /// About the document that is parsed.
    info: DocInfo,
    /// Scripts that have run or must never run.
    pub(crate) started: HashSet<NodeId>,
    pub(crate) slot_watch: crate::slots::SlotWatch,
    /// The elements that scripts gave the ARIA attributes of others.
    pub(crate) references: HashMap<(NodeId, String), Vec<NodeId>>,
    /// The role and ARIA attributes that custom elements have by themselves.
    pub(crate) innate: HashMap<(NodeId, String), String>,
    pub(crate) js: crate::js::Js,
    pub(crate) patterns: crate::validity::Patterns,
    /// Messages for the console: level and text.
    pub console: Vec<(&'static str, String)>,
    /// Boxes of the elements in page coordinates, for the current layout.
    pub(crate) rects: RefCell<Option<Rc<HashMap<NodeId, Rect>>>>,
    /// How many have asked for one of these since the last change.
    rect_asks: Cell<u32>,
    /// For quick searches in this layout.
    pub(crate) places: RefCell<Places>,
    /// Changes whenever something may have moved.
    pub(crate) generation: u64,
    /// The address that `document.referrer` shows.
    pub(crate) referrer: String,
    /// What `document.domain` was set to, also by documents that got their
    /// origin from the same one.
    pub(crate) domain: std::rc::Rc<RefCell<Option<String>>>,
    /// It had its first frame.
    pub(crate) revealed: bool,
    pub(crate) pointer: crate::interact::Pointer,
    /// Set for the world of a worker.
    pub(crate) worker: Option<Box<crate::worker::Side>>,
    /// Its place among those that can have a service worker.
    pub(crate) seat: Option<crate::service::Seat>,
    /// Its audio contexts.
    pub(crate) audio: crate::audio::Audio,
    pub(crate) drawing: crate::js::drawing::Drawing,
}

impl Core {
    /// Whether nobody on the way could have changed the page.
    /// Whether it may share memory with other threads.
    pub(crate) fn is_isolated(&self) -> bool {
        self.rules.isolated && self.rules.embed != rustium_net::Embed::Any && self.is_secure() && self.rules.features.allows("cross-origin-isolated", &self.origin, &self.origin)
    }
    pub(crate) fn is_secure(&self) -> bool {
        let (own, inner) = (Url::parse(&self.origin).ok(), Url::parse(&self.url.pathname()).ok());
        let u = match self.url.scheme.as_str() {
            "about" => self.fallback_base.as_ref().or(own.as_ref()),
            "blob" => own.as_ref().or(inner.as_ref()),
            _ => None,
        };
        if self.rules.insecure || self.url.scheme == "data" {
            return !self.rules.insecure && self.worker.is_some();
        }
        rustium_net::is_trustworthy(u.unwrap_or(&self.url))
    }
    /// The address whose cookies the page has.
    pub(crate) fn cookie_url(&self) -> &Url {
        if self.url.scheme == "about" { self.fallback_base.as_ref().unwrap_or(&self.url) } else { &self.url }
    }
    /// The same without what scripts have done to the address.
    pub(crate) fn first_url(&self) -> &Url {
        if self.url.scheme == "about" { self.cookie_url() } else { &self.born }
    }
    pub(crate) fn new(load: LoadId, url: &Url, markup: &Markup, scripting: bool, viewport: Viewport, env: &Env) -> Core {
        let mut url = url.clone();
        let directive = crate::pointed::take_directive(&mut url);
        let url = &url;
        let scripting = scripting && markup.rules.permits("allow-scripts");
        let viewport = Viewport { no_script: !scripting, ..viewport };
        let parser = if markup.is_xml() {
            let (mut doc, error) = rustium_html::xml::parse_partially(&markup.text);
            if let Some(e) = error {
                add_parse_error(&mut doc, &e);
            }
            Parser::Xml(Box::new(rustium_html::xml::Feed::new(doc)))
        } else {
            let mut p = TreeBuilder::new(&markup.text, &Options { scripting, shadow_roots: true });
            p.modern = url.to_string().starts_with("about:srcdoc") || !matches!(&*markup.mime, "" | "text/html");
            Parser::Html(Box::new(p))
        };
        crate::places::note(url);
        let mut c = Core {
            env: env.clone(),
            url: url.clone(),
            doc: Document::new(),
            base: url.clone(),
            born: url.clone(),
            fallback_base: None,
            origin: if markup.rules.permits("allow-same-origin") { env.origin_of(url) } else { env.opaque_origin() },
            rules: markup.rules.clone(),
            violations: Default::default(),
            asker: Default::default(),
            asker_policy: None,
            asker_from: None,
            creator: None,
            ancestors: Vec::new(),
            around: Vec::new(),
            nonce: nonce(),
            strict: false,
            status: 200,
            by_cssom: false,
            at: None,
            url_from: HashMap::default(),
            links: HashMap::default(),
            waiting: Vec::new(),
            waking: None,
            choosing: Vec::new(),
            refitted: false,
            ways: HashMap::default(),
            states_due: false,
            holders: Vec::new(),
            design: false,
            histories: HashMap::default(),
            framed: HashMap::default(),
            aside: Vec::new(),
            because: None,
            lazy: false,
            unloaded: None,
            trusted_text: HashMap::default(),
            sheet_policy: Default::default(),
            line: (0, 0),
            name: String::new(),
            frames: Default::default(),
            view: (Document::ROOT, rustium_dom::QuirksMode::NoQuirks),
            crossed: (None, None),
            load,
            parser: Some(parser),
            scripting,
            slots: Vec::new(),
            sheet_of: HashMap::default(),
            preferred_set: None,
            resheeted: HashSet::default(),
            parsed: HashMap::default(),
            adopted: HashMap::default(),
            images: HashMap::default(),
            autofocus: Vec::new(),
            askers: Vec::new(),
            submitting: Vec::new(),
            start_at: None,
            activation: None,
            activations: 0,
            storage_seen: env.changed.get(),
            resetting: Vec::new(),
            typing: Default::default(),
            past_names: HashMap::default(),
            no_autofocus: false,
            focus_moves: 0,
            keeps_scroll: false,
            back_to: None,
            externals: Default::default(),
            canvases: HashMap::default(),
            media: HashMap::default(),
            capture: Default::default(),
            codecs: Default::default(),
            calls: Default::default(),
            gpu: Default::default(),
            device: Default::default(),
            locks: Default::default(),
            files: Default::default(),
            cookie_news: Default::default(),
            canvas_changed: false,
            drawn: Default::default(),
            preloads: HashMap::default(),
            coming: VecDeque::new(),
            just_styled: None,
            pending_sheets: 0,
            pending: 0,
            background: 0,
            web_fonts: PageFonts::default(),
            refonted: false,
            font_units_told: Default::default(),
            stylist: None,
            knows_math: false,
            styles: StyleTree::default(),
            zoomed: None,
            sampled: None,
            still: HashMap::default(),
            kept: Default::default(),
            guided_by: 0,
            styles_before: StyleTree::default(),
            layout: None,
            dirty: Dirty::Sheets,
            unsettled: true,
            flipping: false,
            touched: Default::default(),
            patterns: Default::default(),
            motion: Default::default(),
            res: Resources::default(),
            scroll: Scroll::default(),
            found: Default::default(),
            bars: Scrollbars { spaces: Some(rustium_paint::SPACES), ..Default::default() },
            placed: Vec::new(),
            boxless: false,
            page_bars: [0.0; 2],
            no_bars: false,
            has_sticky: false,
            shapes: None,
            glides: Default::default(),
            snaps: Default::default(),
            carousel: Default::default(),
            grabbed: None,
            viewport,
            hovered: Vec::new(),
            active: Vec::new(),
            focused: None,
            focus_visible: false,
            pointed: false,
            by_pointer: false,
            focus_look: None,
            target: None,
            seek_fragment: url.fragment.is_some(),
            actions: Vec::new(),
            tasks: VecDeque::new(),
            after: VecDeque::new(),
            observers: BTreeMap::new(),
            ranges: Vec::new(),
            popup: None,
            mirrors: Default::default(),
            transition: Default::default(),
            scoped: Vec::new(),
            moving: false,
            unrecorded: false,
            selected: None,
            highlights: Vec::new(),
            pointed_at: Default::default(),
            veiled: None,
            smil: Default::default(),
            unveiling: false,
            iterators: Vec::new(),
            owners: HashMap::default(),
            documents: HashMap::default(),
            info: DocInfo { mime: markup.mime.clone(), charset: markup.charset, url: None, quirks: false },
            started: HashSet::default(),
            slot_watch: Default::default(),
            references: HashMap::default(),
            innate: HashMap::default(),
            js: Default::default(),
            console: Vec::new(),
            rects: RefCell::new(None),
            rect_asks: Cell::new(0),
            places: Default::default(),
            generation: 0,
            referrer: String::new(),
            domain: Default::default(),
            revealed: false,
            pointer: Default::default(),
            worker: None,
            seat: None,
            audio: Default::default(),
            drawing: Default::default(),
        };
        if scripting && !markup.is_xml() {
            c.preload(&markup.text);
        }
        c.set_clock();
        if matches!(&*markup.mime, "" | "text/html" | "text/plain") {
            c.point_at(directive, true);
        }
        c
    }

    // ---- loading ------------------------------------------------------

    /// Parses up to the next script. Returns it, or nothing at the end.
    pub(crate) fn parse(&mut self) -> Option<Step> {
        let mut p = self.parser.take()?;
        if self.doc.children(self.doc.page).is_empty() {
            self.documents.insert(self.doc.page, self.info.clone());
            self.note_xml(self.doc.page, self.doc.page);
        }
        let step = self.parse_with(&mut p);
        if step != Step::Done {
            self.parser = Some(p);
        }
        Some(step)
    }
    /// Lets a parser go on until it has to stop, and notes what is new.
    pub(crate) fn parse_with(&mut self, p: &mut Parser) -> Step {
        loop {
            let step = self.parse_part(p);
            match p {
                Parser::Html(p) if step == Step::Remove => std::mem::take(&mut p.gone).into_iter().for_each(|n| self.remove(n)),
                _ => return step,
            }
        }
    }
    fn parse_part(&mut self, p: &mut Parser) -> Step {
        let first = self.doc.len();
        (self.doc.watched, self.doc.disturbed) = (first as u32, false);
        let streams = matches!(p, Parser::Html(p) if p.streams);
        let custom = if streams { self.js.custom.all_names() } else { self.js.custom.parsed_names(self.doc.page) };
        match p {
            Parser::Html(p) => p.custom = custom,
            Parser::Xml(p) => p.custom = custom,
        }
        let step = match p {
            Parser::Html(p) => p.resume(&mut self.doc),
            Parser::Xml(p) => p.resume(&mut self.doc),
        };
        if self.scripting {
            let p = &*p;
            self.options_parsed(first, |n| step != Step::Done && matches!(p, Parser::Html(p) if p.is_open(n)));
        }
        let streams = streams || matches!(p, Parser::Html(p) if p.patched);
        let known = self.after.len();
        for (n, old) in std::mem::take(&mut self.doc.grown) {
            self.text_grown(n, old);
        }
        // The text of a script that is still being parsed.
        let mut i = 0;
        self.after.retain(|a| {
            i += 1;
            i <= known || !matches!(a, After::Script(_))
        });
        let mut changed = Vec::new();
        for i in first..self.doc.len() {
            let n = NodeId(i as u32);
            self.home_parsed(n);
            if let Some(p) = self.doc.parent(n).filter(|p| streams && (p.0 as usize) < first && !changed.contains(p)) {
                changed.push(p);
            }
            if step != Step::Custom(n) {
                self.record_parsed(n);
            }
            if let Some(p) = self.doc.parent(n).filter(|&p| self.doc.has_shadow && self.doc.element(p).is_some_and(|e| e.shadow.is_some())) {
                self.slots_after_insert(p, &[n]);
            }
            if self.doc.element(n).is_some() && self.in_page(n) {
                self.arrived(n);
            }
        }
        changed.iter().for_each(|&p| self.children_changed(p));
        // The parser decides when its own scripts run.
        self.after.retain(|a| !matches!(a, After::Script(n) if n.0 as usize >= first || changed.contains(n)));
        self.doc.watched = 0;
        if self.doc.disturbed {
            self.mark(Dirty::Style);
        } else {
            for i in first..self.doc.len() {
                let n = NodeId(i as u32);
                if let Some(p) = self.doc.parent(n).filter(|p| (p.0 as usize) < first) {
                    self.touch_children(p, &[n], false);
                }
            }
            self.mark(Dirty::Layout);
        }
        step
    }

    /// Lets the parser go on with another element in the place of one.
    pub(crate) fn replace_parsed(&mut self, old: NodeId, new: NodeId) {
        match &mut self.parser {
            Some(Parser::Html(p)) => p.replace(old, new),
            Some(Parser::Xml(p)) => p.replace(old, new),
            None => {}
        }
    }

    /// Finds the scripts and style sheets of a page and requests them, so
    /// that they do not have to wait for each other.
    fn preload(&mut self, html: &str) {
        let doc = rustium_html::parse(html, true);
        let base = base_url(&doc, &self.url, &self.url);
        let encode = crate::encoding::query_encoder(self.charset());
        for n in doc.descendants(doc.page) {
            let Some(e) = doc.element(n) else { continue };
            let rel = || e.attr("rel").unwrap_or("").to_ascii_lowercase();
            let link = match e.name.as_str() {
                "script" if e.attr("nomodule").is_none() => doc.script_address(n),
                "link" if rel() == "stylesheet" || rel() == "modulepreload" => e.attr("href"),
                "link" if rel() == "preload" && matches!(e.attr("as"), Some("script" | "style")) => e.attr("href"),
                "meta" if brings_policy(e) => {
                    self.coming.push_back(None);
                    continue;
                }
                _ => None,
            };
            let media = e.attr("media").is_none_or(|m| {
                rustium_css::media::matches(&rustium_css::tokenizer::tokenize(m), &self.viewport)
            });
            if let Some(url) = link.filter(|l| !l.trim().is_empty() && media).and_then(|l| Url::parse_encoding(l, Some(&base), encode.as_ref().map(|e| e as _)).ok()) {
                let cors = e.attr("crossorigin");
                let module = rel() == "modulepreload" || e.attr("type").is_some_and(|t| t.trim().eq_ignore_ascii_case("module"));
                let script = e.name == "script";
                let mut asker = asker_from(e, None, script);
                asker.what = Some(if script || module || e.attr("as") == Some("script") { Use::Script } else { Use::Style });
                let cors = if module { Cors::of_module(cors) } else { Cors::from_attr(cors) };
                let policy = e.attr("referrerpolicy").and_then(ReferrerPolicy::parse);
                self.coming.push_back(Some(Coming { url, cors, script, asker, policy }));
            }
        }
        self.preload_more();
    }
    /// Requests what comes before the next `<meta>` with a policy, which has
    /// to be read before anything behind it is asked for.
    fn preload_more(&mut self) {
        while let Some(Some(c)) = self.coming.pop_front() {
            let key = c.url.to_string();
            if !matches!(c.url.scheme.as_str(), "http" | "https") || self.preloads.contains_key(&key) {
                continue;
            }
            // What is against a policy is told about when it is really used.
            let (told, what) = (crate::policy::Violations::default(), c.asker.what.unwrap_or(Use::Script));
            policy::allows_url(&self.rules.csp, &told, what, &c.url, &c.url, &c.asker);
            if !self.rules.integrity.is_empty() {
                policy::allows_unchecked(&self.rules, &told, what, &c.url, c.cors != Cors::No && policy::is_known(&c.asker.integrity));
            }
            if !told.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                continue;
            }
            self.preloads.insert(key.clone(), Preload::Pending(Vec::new()));
            self.because = Some(if c.script { "script" } else { "link" });
            (self.asker, self.asker_policy) = (c.asker, c.policy);
            let accept = if what == Use::Style { "text/css,*/*;q=0.1" } else { "*/*" };
            if !self.request_as(Kind::Preload(key.clone()), c.url, accept, c.cors) {
                self.preloads.remove(&key);
            }
            self.because = None;
        }
    }

    /// Whether style sheets have arrived, so that the page can be shown.
    pub fn is_ready(&self) -> bool {
        self.pending_sheets == 0
    }
    /// Whether nothing of the page has been shown yet, as style sheets are still
    /// on their way. Working out what it looks like before then is wasted.
    pub(crate) fn awaits_looks(&self) -> bool {
        self.pending_sheets > 0 && !self.revealed && self.worker.is_none()
    }
    pub fn is_idle(&self) -> bool {
        self.pending == 0 && self.background == 0
    }
    pub fn title(&self) -> String {
        self.doc.title()
    }

    /// Whether the page may load something from an address.
    pub(crate) fn may_load(&self, url: &Url) -> bool {
        // Pages from the network must not read local files.
        url.scheme != "file" || self.url.scheme == "file"
    }

    /// The address that requests of this document come from.
    pub(crate) fn source_url(&self) -> Url {
        self.creator.clone().filter(|_| self.url.scheme == "about" && self.url.pathname() == "srcdoc").unwrap_or_else(|| self.url.clone())
    }
    /// Who requests come from, if the address does not tell.
    pub(crate) fn initiator(&self) -> Option<Url> {
        let plain = matches!(self.url.scheme.as_str(), "http" | "https" | "file");
        (!plain).then(|| Url::parse(&self.origin).or_else(|_| Url::parse("data:,")).ok()).flatten()
    }
    /// Where the origin stores things. Inside of other sites it is not where
    /// it does that on its own.
    pub(crate) fn storage_place(&self) -> String {
        partitioned(&self.origin, &self.around)
    }
    /// Where its requests come from.
    pub(crate) fn place(&self) -> Place {
        self.placed(self.around.clone())
    }
    /// The same for a document that is in this one.
    pub(crate) fn place_within(&self, frame: NodeId, doc: &Document) -> Place {
        let ring = self.ring_of(frame, doc);
        // Frames without credentials may show whatever others can get as well.
        let mut place = self.placed(ring);
        let src = doc.attr(frame, "src").and_then(|s| self.base.join(s.trim()).ok()).map(|u| u.origin());
        let rules = crate::features::Frame::new(doc.attr(frame, "allow"), false, src);
        // What has no origin of its own is not told anything.
        let apart = doc.attr(frame, "sandbox").is_some_and(|s| !s.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("allow-same-origin")));
        place.hints = if apart { Vec::new() } else { self.hints(|f| self.rules.features.list_within(f, &self.origin, &rules)) };
        if place.is_free() { Place { embed: rustium_net::Embed::Any, watch: rustium_net::Embed::Any, ..place } } else { place }
    }
    fn placed(&self, around: Vec<String>) -> Place {
        let safe = |s: &str| s.starts_with("https:");
        let creator = self.creator.as_ref().filter(|_| !matches!(self.url.scheme.as_str(), "http" | "https"));
        let strict = safe(&self.origin) || self.url.scheme == "https" || creator.is_some_and(|c| c.scheme == "https") || self.around.iter().any(|s| safe(s));
        Place { around, strict: strict || self.strict, upgrade: policy::upgrades(&self.rules), embed: self.rules.embed, watch: self.rules.watch, hints: self.hints(|f| self.rules.features.list(f, &self.origin)) }
    }
    /// The sites around a document that is in this one.
    pub(crate) fn ring(&self) -> Vec<String> {
        let own = Url::parse(&self.origin).map_or("null".into(), |u| rustium_net::site(&u));
        std::iter::once(own).chain(self.around.iter().cloned()).collect()
    }
    /// The same for one in a frame, which may be without credentials.
    pub(crate) fn ring_of(&self, frame: NodeId, doc: &Document) -> Vec<String> {
        let mut ring = self.ring();
        if let Some(top) = ring.last_mut().filter(|t| !t.contains('!') && doc.attr(frame, "credentialless").is_some() && doc.is_html(frame, "iframe")) {
            *top += &format!("!{:x}", self.nonce);
        }
        ring
    }
    /// It is in a frame without credentials.
    pub(crate) fn is_alone(&self) -> bool {
        self.around.last().is_some_and(|t| t.contains('!'))
    }
    /// How much requests tell about the document.
    pub(crate) fn referral(&self) -> ReferrerPolicy {
        if self.origin.starts_with("null") { ReferrerPolicy::NoReferrer } else { self.rules.referrer }
    }
    /// Asks the policies whether something may come from an address. `first`
    /// is where a chain of redirects began.
    pub(crate) fn may_use(&mut self, what: Use, url: &Url, first: &Url, asker: &Asker) -> bool {
        let ok = self.rules.csp.is_empty() || policy::allows_url(&self.rules.csp, &self.violations, what, url, first, asker);
        if !ok {
            self.log("error", &format!("Refused to load '{url}' because it violates the page's Content Security Policy."));
        }
        self.tell_violations(None);
        ok
    }
    pub(crate) fn may_inline(&mut self, what: Inline, asker: &Asker, text: &str) -> bool {
        let ok = self.rules.csp.is_empty() || policy::allows_inline(&self.rules.csp, &self.violations, what, asker, text);
        if !ok {
            self.log("error", "Refused to use what is written in the page because it violates its Content Security Policy.");
        }
        self.tell_violations(None);
        ok
    }
    /// Checks the redirects of a request.
    pub(crate) fn guard(&self, what: Use, url: &Url, asker: &Asker) -> Option<Guard> {
        if self.rules.csp.is_empty() {
            return None;
        }
        let (csp, out, first, asker) = (self.rules.csp.clone(), self.violations.clone(), url.clone(), asker.clone());
        Some(Guard(std::sync::Arc::new(move |u| policy::allows_url(&csp, &out, what, u, &first, &asker))))
    }
    /// Makes tasks of what was against the policies.
    pub(crate) fn tell_violations(&mut self, at: Option<(String, u32, u32)>) {
        let at = at.or(self.at.take());
        let new = std::mem::take(&mut *self.violations.lock().unwrap_or_else(|e| e.into_inner()));
        self.tasks.extend(new.into_iter().map(|v| Task::Violation(Box::new(v), at.clone())));
    }
    /// Lets the time of the page begin with the request for it.
    pub(crate) fn set_clock(&mut self) {
        if let Some((t, ..)) = &self.rules.timing {
            self.js.timers.start = t.start;
        }
        self.js.timers.reach(6);
    }
    /// Notes that what a script contains now is what it should.
    pub(crate) fn trust_text(&mut self, n: NodeId) {
        if policy::trusted_state(&self.rules.csp) > 0 {
            let text = self.doc.text_content(n);
            self.trusted_text.insert(n, text);
        }
    }
    /// What policies want to know about an element.
    pub(crate) fn asker_of(&self, n: NodeId, parser_inserted: bool) -> Asker {
        self.doc.element(n).map(|e| asker_from(e, Some(n), parser_inserted)).unwrap_or_default()
    }
    /// The `referrerpolicy` of an element.
    pub(crate) fn policy_of(&self, n: NodeId) -> Option<ReferrerPolicy> {
        self.doc.attr(n, "referrerpolicy").and_then(ReferrerPolicy::parse)
    }
    /// Looks at a `style` attribute that is new.
    pub(crate) fn vet_style(&mut self, n: NodeId) {
        if self.rules.csp.is_empty() {
            return;
        }
        let Some(text) = self.doc.attr(n, "style").map(str::to_string) else { return };
        let own = self.doc.element(n).is_some_and(|e| e.state.style_own);
        let off = !own && !self.may_inline(Inline::StyleAttr, &Asker { node: Some(n), ..Default::default() }, &text);
        if let Some(e) = self.doc.element_mut(n).filter(|e| e.state.style_off != off) {
            e.state.style_off = off;
            self.mark(Dirty::Style);
        }
    }
    /// Reads the policies that a `<meta>` brings.
    pub(crate) fn read_meta(&mut self, n: NodeId) {
        if self.doc.attr(n, "name").is_some_and(|m| m.eq_ignore_ascii_case("color-scheme")) {
            self.read_schemes();
        }
        self.apply_meta(n);
        if !self.coming.is_empty() && self.doc.element(n).is_some_and(brings_policy) {
            self.preload_more();
        }
    }
    /// Finds out what colour schemes the page is made for, from the first
    /// `<meta name=color-scheme>` that says so.
    pub(crate) fn read_schemes(&mut self) {
        let doc = &self.doc;
        let names = |n: NodeId| {
            let e = doc.element(n).filter(|e| e.is_html("meta") && e.attr("name").is_some_and(|m| m.eq_ignore_ascii_case("color-scheme")))?;
            let l: Vec<String> = e.attr("content")?.split_ascii_whitespace().map(str::to_ascii_lowercase).collect();
            let fine = |s: &String| s.starts_with(|c: char| c.is_alphabetic() || matches!(c, '-' | '_')) && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
            (!l.is_empty() && l.iter().all(fine)).then(|| (l.iter().any(|s| s == "light"), l.iter().any(|s| s == "dark")))
        };
        let schemes = doc.descendants(doc.page).find_map(names).unwrap_or_default();
        if schemes != self.viewport.schemes {
            self.viewport.schemes = schemes;
            self.dirty = Dirty::Sheets;
        }
    }
    fn apply_meta(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        let Some(content) = e.attr("content") else { return };
        if e.attr("name").is_some_and(|m| m.eq_ignore_ascii_case("referrer")) {
            let policy = match content.trim().to_ascii_lowercase().as_str() {
                "never" => Some(ReferrerPolicy::NoReferrer),
                "default" => Some(ReferrerPolicy::default()),
                "always" => Some(ReferrerPolicy::UnsafeUrl),
                "origin-when-crossorigin" => Some(ReferrerPolicy::OriginWhenCrossOrigin),
                c => ReferrerPolicy::parse(c),
            };
            self.rules.referrer = policy.unwrap_or(self.rules.referrer);
        } else if e.attr("http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("content-security-policy")) {
            let in_head = self.doc.parent(n).is_some_and(|p| self.doc.is_html(p, "head"));
            if in_head {
                self.rules.csp.extend(Csp::of_meta(content, Some(&self.source_url())));
            }
        } else if let Some(how) = e.attr("http-equiv").filter(|h| h.eq_ignore_ascii_case("accept-ch") || h.eq_ignore_ascii_case("delegate-ch")) {
            let (how, content) = (how.to_string(), content.to_string());
            if self.js.depth == 0 && self.doc.parent(n).is_some_and(|p| self.doc.is_html(p, "head")) {
                self.read_hints(&how, &content);
            }
        }
    }
    /// Hides the `nonce` of an element where a header has set a policy.
    pub(crate) fn hide_nonce(&mut self, n: NodeId) {
        if let Some(v) = self.doc.attr(n, "nonce").filter(|v| !v.is_empty()).map(str::to_string) {
            self.set_attribute(n, "nonce", "");
            if let Some(e) = self.doc.element_mut(n) {
                e.state.nonce = Some(v);
            }
        }
    }

    /// The origin as other sites get to see it.
    pub(crate) fn origin_text(&self) -> &str {
        if self.origin.starts_with("null") { "null" } else { &self.origin }
    }
    /// Whether a response to a request with `Cors` may be used here.
    pub(crate) fn may_read(&self, r: &Response, cors: Cors) -> bool {
        if !matches!(r.url.scheme.as_str(), "http" | "https") || r.url.origin() == self.origin {
            return true;
        }
        match r.headers.get("access-control-allow-origin").map(str::trim) {
            Some("*") => cors != Cors::Include,
            Some(o) => {
                let cookies = r.headers.get("access-control-allow-credentials").map(str::trim) == Some("true");
                o == self.origin_text() && (cors != Cors::Include || cookies)
            }
            None => false,
        }
    }

    pub(crate) fn request(&mut self, kind: Kind, url: Url, accept: &str) -> bool {
        self.request_as(kind, url, accept, Cors::No)
    }
    /// Nobody has asked for the next request.
    pub(crate) fn forget_asker(&mut self) {
        (self.asker, self.asker_policy, self.asker_from) = Default::default();
    }
    pub(crate) fn request_as(&mut self, kind: Kind, url: Url, accept: &str, cors: Cors) -> bool {
        let script = self.asker_from.take();
        let (mut asker, policy) = (std::mem::take(&mut self.asker), self.asker_policy.take());
        if !self.may_load(&url) {
            return false;
        }
        let mut url = url;
        if policy::upgrades(&self.rules) && url.scheme == "http" {
            url.scheme = "https".into();
        }
        let what = match &kind {
            Kind::Sheet(slot) => {
                asker = self.slots[*slot].owner.map(|n| self.asker_of(n, false)).unwrap_or_default();
                Some(Use::Style)
            }
            Kind::Script(_) => Some(asker.what.unwrap_or(Use::Script)),
            Kind::Image(_) => Some(if asker.node.is_some_and(|n| self.doc.is_html(n, "object") || self.doc.is_html(n, "embed")) { Use::Object } else { Use::Image }),
            Kind::Font(_) => Some(Use::Font),
            Kind::Preload(_) => asker.what,
            _ => None,
        };
        let because = self.because.or_else(|| Some(match &kind {
            Kind::Sheet(slot) if self.slots[*slot].owner.is_some() => "link",
            Kind::Image(_) => match self.doc.element(asker.node?)?.name.as_str() {
                "img" => "img",
                "input" => "input",
                "image" => "image",
                "video" => "video",
                "object" => "object",
                "embed" => "embed",
                "link" => "link",
                _ => "other",
            },
            Kind::Script(_) => "script",
            Kind::Preload(_) => "link",
            Kind::External(_) => "use",
            _ => return None,
        })).unwrap_or("css");
        let dest = match (&kind, what) {
            (Kind::Font(_), _) | (_, Some(Use::Font)) => "font",
            (Kind::Image(_) | Kind::External(_), _) => "image",
            (Kind::Preload(k), None) if k.starts_with("prefetch:") => "empty",
            _ if asker.dest.is_some() => asker.dest.unwrap_or_default(),
            (_, Some(Use::Style)) => "style",
            (_, Some(Use::Script)) => "script",
            (_, Some(Use::Media)) => "video",
            _ => "empty",
        };
        let by_cors = cors != Cors::No || matches!(kind, Kind::Font(_));
        let choice = matches!(kind, Kind::Image(_)) && asker.node.is_some_and(|n| self.choosing.contains(&n));
        asker.node = None;
        let integrity = asker.integrity.clone();
        if what.is_some_and(|w| !self.may_use(w, &url, &url, &asker)) {
            return false;
        }
        if !self.rules.integrity.is_empty() {
            let checked = cors != Cors::No && policy::is_known(&asker.integrity);
            let ok = what.is_none_or(|w| policy::allows_unchecked(&self.rules, &self.violations, w, &url, checked));
            self.tell_violations(None);
            if !ok {
                return false;
            }
        }
        let from = match &kind {
            Kind::Sheet(_) => self.url_from.get(&url.to_string()),
            Kind::Image(k) | Kind::Font(k) | Kind::External(k) => self.url_from.get(crate::pictures::address(k)),
            _ => None,
        };
        let from = from.cloned();
        self.pending += 1;
        let blocking = match &kind {
            Kind::Sheet(_) => self.parser.is_some(),
            Kind::Script(_) => self.parser.is_some() && self.js.scripts.by_parser && !self.lazy,
            _ => false,
        };
        if matches!(kind, Kind::Sheet(_) | Kind::Script(_)) {
            match self.preloads.get_mut(&url.to_string()) {
                Some(Preload::Pending(waiting)) => {
                    waiting.push(kind);
                    return true;
                }
                Some(Preload::Done(r)) => {
                    let result = r.clone().map(Payload::Response);
                    self.env.fetcher.answer(Reply { load: self.load, kind, result });
                    return true;
                }
                None => {}
            }
        }
        // Pages are asked for in the same way ahead.
        let accept = if asker.what.is_none() && matches!(&kind, Kind::Preload(k) if k.starts_with("prefetch:")) { "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8" } else { accept };
        let mut request = Request {
            headers: vec![("Accept".into(), accept.into())],
            referrer: Some(script.or(from.as_ref().map(|f| f.0.clone())).unwrap_or_else(|| self.source_url())),
            initiator: self.initiator(),
            place: self.place(),
            set: choice,
            policy: policy.or(from.map(|f| f.1)).unwrap_or(self.referral()),
            guard: what.and_then(|w| self.guard(w, &url, &asker)),
            ..Default::default()
        };
        for (k, v) in [("Sec-Fetch-Dest", dest), ("Sec-Fetch-Mode", if by_cors { "cors" } else { "no-cors" })] {
            request.headers.push((k.into(), v.into()));
        }
        if let Some(w) = asker.width {
            let list = |f: &str| self.rules.features.list(f, &self.origin);
            request.place.hints.extend(self.width_hints(w, list));
        }
        let other = url.origin() != self.origin;
        if cors != Cors::No && other && matches!(url.scheme.as_str(), "http" | "https") {
            request.headers.push(("Origin".into(), self.origin_text().into()));
        }
        if matches!(&kind, Kind::Preload(k) if k.starts_with("prefetch:")) {
            request.headers.push(("Sec-Purpose".into(), "prefetch".into()));
        }
        request.credentials = match cors {
            Cors::No if !by_cors => "include",
            Cors::No | Cors::SameOrigin => "same-origin",
            Cors::Omit => "omit",
            _ => "include",
        };
        request.integrity = integrity;
        request.anonymous = cors == Cors::Omit || cors == Cors::SameOrigin && other;
        self.env.fetcher.send(Job { load: self.load, kind, url, request, initiator: Some((because, by_cors, blocking)) });
        true
    }

    /// Requests an image for an element.
    pub(crate) fn ask_for_image(&mut self, n: NodeId, policy: Option<ReferrerPolicy>, key: &str) {
        let width = if self.rules.hints.iter().any(|h| h.ends_with("width")) {
            let auto = self.wanted(n).and_then(|w| w.width);
            images::promised(&self.doc, n, &self.viewport, auto)
        } else {
            None
        };
        self.asker = Asker { node: Some(n), width, ..Default::default() };
        self.asker_policy = policy;
        self.request_image(key);
        (self.asker, self.asker_policy) = Default::default();
    }
    /// Prepares the next request for how a style sheet wants it.
    pub(crate) fn heed(&mut self, w: &rustium_css::tokenizer::Wishes) -> Option<Cors> {
        if let Some(p) = &w.policy {
            self.asker_policy = ReferrerPolicy::parse(p);
        }
        if let Some(i) = &w.integrity {
            self.asker.integrity = i.to_string();
        }
        w.cross_origin.map(|c| if c { Cors::Include } else { Cors::SameOrigin })
    }
    pub(crate) fn request_image(&mut self, key: &str) {
        let mut cors = Cors::from_attr(self.asker.node.and_then(|n| self.doc.attr(n, "crossorigin")));
        if key.contains('\u{1}') {
            cors = self.heed(&rustium_css::tokenizer::wishes(key).1).unwrap_or(cors);
        }
        // One that nobody may read is of no use for those who want to.
        let known = self.images.get(key).is_some_and(|i| cors == Cors::No || i.cors == cors || i.clean);
        if key.is_empty() || known {
            self.promote(&Kind::Image(key.to_string()));
            return;
        }
        let waiting = self.images.remove(key).map(|i| i.waiting).unwrap_or_default();
        self.images.insert(key.to_string(), ImageState { cors, waiting, ..Default::default() });
        let accept = "image/jxl,image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
        let sent = self.resolve(crate::pictures::address(key)).is_ok_and(|url| self.request_as(Kind::Image(key.to_string()), url, accept, cors));
        if !sent {
            self.image_done(key, false);
        }
    }
    fn image_done(&mut self, key: &str, ok: bool) {
        let Some(i) = self.images.get_mut(key) else { return };
        i.loaded = Some(ok);
        i.when = Some(std::time::Instant::now());
        for n in std::mem::take(&mut i.waiting) {
            self.image_came(n, key, ok);
        }
    }
    pub(crate) fn image_event(&mut self, n: NodeId, ok: bool) {
        self.js.vitals.came.insert(n, std::time::Instant::now());
        if self.is_img(n) || self.doc.is_html(n, "input") {
            self.set_broken(n, !ok);
        }
        // An object shows its contents instead.
        if !ok && (self.doc.is_html(n, "object") || self.doc.is_html(n, "embed")) {
            if let Some(e) = self.doc.element_mut(n) {
                e.current_src = None;
            }
            self.mark(Dirty::Layout);
            if self.scripting {
                self.hold_inner(n);
            }
        }
        self.tasks.push_back(Task::Event { target: Some(n), kind: if ok { "load" } else { "error" }, bubbles: false });
    }

    /// Chooses and requests the image of an element whose attributes changed.
    pub(crate) fn request_poster(&mut self, n: NodeId) {
        let poster = self.doc.element(n).filter(|e| e.is_html("video")).and_then(|e| e.attr("poster"));
        if let Some(p) = poster.filter(|p| !p.trim().is_empty()).map(str::to_string) {
            if self.defers(n) {
                return;
            }
            self.request_image(&p);
        }
    }
    /// Whether an element is to load only once it comes near the viewport,
    /// which is watched from now on.
    pub(crate) fn defers(&mut self, n: NodeId) -> bool {
        let lazy = self.scripting && self.waking != Some(n) && self.is_lazy(n);
        if let Some(e) = self.doc.element_mut(n) {
            e.state.deferred = lazy;
        }
        if lazy && self.in_page(n) {
            self.after.push_back(After::Lazy(n));
        }
        lazy
    }
    pub(crate) fn is_lazy(&self, n: NodeId) -> bool {
        self.doc.attr(n, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"))
    }
    pub(crate) fn refresh_image(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        if e.is_html("img") {
            return self.update_image(n);
        }
        let source = if e.ns == rustium_dom::Namespace::Svg {
            let url = rustium_paint::href(e).filter(|u| !u.is_empty());
            url.map(|u| images::Source { url: u.to_string(), density: 1.0 })
        } else {
            let is_image = e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
            e.attr("src").filter(|_| is_image).map(|s| images::Source { url: s.to_string(), density: 1.0 })
        };
        let svg = e.ns == rustium_dom::Namespace::Svg;
        let differs = source.as_ref().filter(|_| !svg).filter(|s| e.attr("src") != Some(&s.url)).map(|s| s.url.clone());
        // Other elements show an image if theirs seems to be one.
        if self.is_holder(n) {
            match held_image(e, !self.scripting) {
                Some(s) => self.show_held_image(n, s),
                None if e.current_src.is_some() => {
                    self.doc.element_mut(n).unwrap().current_src = None;
                    self.mark(Dirty::Layout);
                }
                None => {}
            }
            return;
        }
        if e.current_src != differs {
            if let Some(e) = self.doc.element_mut(n) {
                e.current_src = differs;
            }
        }
        let Some(s) = source else { return };
        let policy = self.policy_of(n);
        self.ask_for_image(n, policy, &s.url);
        self.await_image(n, &s.url);
    }
    /// Shows an image in an `<object>` or `<embed>`.
    pub(crate) fn show_held_image(&mut self, n: NodeId, s: images::Source) {
        self.mark(Dirty::Layout);
        if let Some(e) = self.doc.element_mut(n) {
            e.current_src = Some(s.url.clone());
        }
        let policy = self.policy_of(n);
        self.ask_for_image(n, policy, &s.url);
        self.await_image(n, &s.url);
    }
    fn await_image(&mut self, n: NodeId, key: &str) {
        match self.images.get_mut(key) {
            Some(ImageState { loaded: Some(ok), .. }) => {
                let ok = *ok;
                self.image_event(n, ok);
                self.mark(Dirty::Layout);
            }
            Some(i) if !i.waiting.contains(&n) => i.waiting.push(n),
            _ => {}
        }
    }

    /// Requests background images used by the current styles.
    fn collect_backgrounds(&mut self) {
        let mut urls: Vec<Rc<str>> = Vec::new();
        for n in self.styled_now() {
            if let Some(e) = self.doc.element(n).filter(|e| e.ns == rustium_dom::Namespace::Svg && matches!(e.name.as_str(), "image" | "feImage")) {
                let url = rustium_paint::href(e).filter(|u| !u.is_empty() && !u.starts_with('#'));
                urls.extend(url.filter(|u| !self.images.contains_key(*u)).map(Rc::from));
            }
            let pseudo = |p| self.styles.pseudo(n, p);
            for s in self.styles.get(n).into_iter().chain(PseudoElement::STYLED.into_iter().filter_map(pseudo)) {
                let mut layers = Vec::new();
                s.background.image.iter().chain(s.mask.image.iter()).for_each(|i| i.urls(&mut layers));
                // These are elements of the document, not images.
                layers.retain(|u| !u.starts_with('#'));
                let content = s.content.iter().flat_map(|c| c.iter()).filter_map(|i| match i {
                    ContentItem::Url(u) => Some(u),
                    _ => None,
                });
                let border = rustium_css::border_image::BorderImage::of(s).map(|b| b.source);
                let mut around = Vec::new();
                border.iter().for_each(|i| i.urls(&mut around));
                let shape = s.shape_image().and_then(|i| if let Image::Url(u) = i { Some(u) } else { None });
                urls.extend(shape.filter(|u| !self.images.contains_key(&**u)));
                let marker = Some(s).filter(|s| s.is_list_item()).and_then(|s| s.list_image());
                urls.extend(marker.filter(|u| !self.images.contains_key(&**u)));
                urls.extend(around.into_iter().filter(|u| !self.images.contains_key(&***u)).cloned());
                urls.extend(layers.into_iter().chain(content).filter(|u| !self.images.contains_key(&***u)).cloned());
            }
        }
        for u in urls {
            self.request_image(&u);
        }
    }

    /// The elements that can have a style now which they did not have before.
    fn styled_now(&self) -> Vec<NodeId> {
        match &self.just_styled {
            Some(l) => {
                let mut l: Vec<NodeId> = l.iter().copied().collect();
                l.sort_unstable_by_key(|n| n.0);
                l
            }
            None => self.doc.flat_descendants(self.doc.page),
        }
    }

    /// Requests other documents that SVG elements refer to parts of.
    fn collect_externals(&mut self) {
        use rustium_css::style::SvgPaint;
        let mut found: Vec<String> = Vec::new();
        let outside: Vec<NodeId> = self.doc.externals.values().copied().filter(|&n| n != self.doc.page).collect();
        let outside: Vec<NodeId> = outside.into_iter().flat_map(|r| self.doc.descendants(r)).collect();
        for n in self.styled_now().into_iter().chain(outside) {
            let Some(e) = self.doc.element(n) else { continue };
            let is_svg = e.ns == rustium_dom::Namespace::Svg;
            if !is_svg && self.styles.get(n).is_none_or(|s| s.raw.is_empty() && !s.mask.has_image()) {
                continue;
            }
            let mut add = |url: &str| {
                let base = url.trim().split_once('#').map_or("", |u| u.0);
                if !base.is_empty() && !self.externals.contains(base) && !found.iter().any(|f| f == base) {
                    found.push(base.to_string());
                }
            };
            if is_svg && matches!(e.name.as_str(), "use" | "textPath" | "linearGradient" | "radialGradient" | "pattern") {
                rustium_paint::href(e).into_iter().for_each(&mut add);
            }
            let Some(s) = self.styles.get(n) else { continue };
            let mut masks = Vec::new();
            s.mask.image.iter().for_each(|i| i.urls(&mut masks));
            masks.into_iter().filter(|u| u.contains('#')).for_each(|u| add(u));
            for p in [&s.text.fill, &s.text.stroke].into_iter().filter(|_| is_svg) {
                if let SvgPaint::Url(u, _) = p {
                    add(u);
                }
            }
            for name in ["clip-path", "filter", "marker-start", "marker-mid", "marker-end"] {
                use rustium_css::tokenizer::Token;
                match s.raw(name).map(|t| &**t) {
                    Some([Token::Url(u), ..] | [Token::Function(_), Token::String(u), ..]) => add(u),
                    _ => {}
                }
            }
        }
        for key in found {
            self.externals.insert(key.clone());
            let Ok(url) = self.resolve(&key) else { continue };
            if url.without_fragment().to_string() == self.url.without_fragment().to_string() {
                self.doc.externals.insert(key, self.doc.page);
                self.mark(Dirty::Style);
            } else if url.origin() == self.origin {
                self.request(Kind::External(key), url, "image/svg+xml,*/*;q=0.8");
            }
        }
    }

    /// Keeps the tree of another document for those that refer to it.
    fn add_external(&mut self, key: String, r: rustium_net::Response) {
        let mime = mime_essence(&r.content_type());
        let (text, _) = rustium_net::decode_xml(&r.body, &r.content_type());
        let mut doc = if mime.ends_with("html") && mime != "application/xhtml+xml" {
            rustium_html::parse(&text, false)
        } else {
            rustium_html::xml::parse_partially(&text).0
        };
        let Some(root) = doc.document_element() else { return };
        // Its addresses are relative to its own.
        for n in doc.descendants(root).collect::<Vec<_>>() {
            let Some(e) = doc.element_mut(n) else { continue };
            for a in e.attrs.iter_mut().filter(|a| matches!(a.name.as_str(), "href" | "xlink:href")) {
                if !a.value.trim().starts_with('#') {
                    if let Ok(url) = r.url.join(&a.value) {
                        a.value = url.to_string();
                    }
                }
            }
        }
        let root = self.doc.import(&doc, root);
        self.doc.externals.insert(key, root);
        let moving = self.doc.descendants(root).filter(|&n| self.doc.element(n).is_some_and(crate::smil::is_animation));
        for n in moving.collect::<Vec<_>>() {
            self.animation_arrived(n);
        }
        self.mark(Dirty::Style);
    }

    /// Handles a finished request made by this page.
    pub(crate) fn receive(&mut self, reply: Reply) {
        self.tell_violations(None);
        self.promote(&reply.kind);
        self.pending = self.pending.saturating_sub(1);
        match (reply.kind, reply.result) {
            (Kind::Preload(url), result) => {
                let result = match result {
                    Ok(Payload::Response(r)) => Ok(r),
                    Ok(_) => Err("unexpected kind of response".into()),
                    Err(e) => Err(e),
                };
                if let Some(Preload::Pending(waiting)) = self.preloads.insert(url, Preload::Done(result.clone())) {
                    for kind in waiting {
                        let result = result.clone().map(Payload::Response);
                        self.env.fetcher.answer(Reply { load: self.load, kind, result });
                    }
                }
            }
            (Kind::Ahead(id), result) => crate::ahead::arrived(self, id, result),
            (Kind::Sheet(slot), result) => {
                self.pending_sheets = self.pending_sheets.saturating_sub(1);
                let mut ok = false;
                if let Ok(Payload::Response(r)) = result {
                    let mime = mime_essence(&r.content_type());
                    // Standards mode insists on the right type.
                    let owner = self.slots[slot].owner;
                    let wishes = &self.slots[slot].wishes;
                    let integrity = wishes.integrity.as_deref().or_else(|| owner.and_then(|n| self.doc.attr(n, "integrity"))).unwrap_or("");
                    let cors = match wishes.cross_origin {
                        Some(c) => if c { Cors::Include } else { Cors::SameOrigin },
                        None => Cors::from_attr(owner.and_then(|n| self.doc.attr(n, "crossorigin"))),
                    };
                    let known = integrity.trim().is_empty() || (!policy::is_known(integrity) || if cors == Cors::No { r.url.origin() == self.origin } else { self.may_read(&r, cors) }) && policy::is_intact(integrity, &r.body);
                    if !known {
                        self.log("error", &format!("Failed to find a valid digest in the 'integrity' attribute for resource '{}'.", r.url));
                    } else if mime == "text/css" || mime.is_empty() || self.quirks() && self.is_near(&r.url, slot) {
                        let s = &self.slots[slot];
                        let own = s.owner.and_then(|n| encoding_rs::Encoding::for_label(self.doc.attr(n, "charset")?.as_bytes()));
                        let around = own.unwrap_or_else(|| crate::encoding::named(s.charset.unwrap_or(self.charset())));
                        let (css, charset) = decode_sheet(&r.body, &r.content_type(), Some(around));
                        self.slots[slot].charset = Some(charset);
                        let straight = r.timing.as_ref().is_none_or(|t| t.hops.iter().all(|h| h.0.origin() == self.origin));
                        self.slots[slot].clean = r.url.origin() == self.origin && straight || !matches!(r.url.scheme.as_str(), "http" | "https") || cors != Cors::No && self.may_read(&r, cors);
                        self.sheet_policy = r.headers.all("referrer-policy").and_then(|p| ReferrerPolicy::from_header(&p)).unwrap_or_default();
                        self.fill_slot(slot, &css, &r.url);
                        ok = true;
                    }
                }
                if !ok {
                    // It is there, but nobody may look.
                    let s = &mut self.slots[slot];
                    (s.loaded, s.clean) = (true, false);
                }
                self.settle_sheet(slot, ok);
            }
            (Kind::Image(key), Ok(Payload::Image(mut b, r))) => {
                let cors = self.images.get(&key).map_or(Cors::No, |i| i.cors);
                let straight = r.timing.as_ref().is_none_or(|t| t.hops.iter().all(|h| h.0.origin() == self.origin));
                let clean = r.url.origin() == self.origin && straight || !matches!(r.url.scheme.as_str(), "http" | "https") || cors != Cors::No && self.may_read(&r, cors);
                if cors != Cors::No && !clean {
                    self.log("error", &format!("Access to image at '{}' from origin '{}' has been blocked by CORS policy.", r.url, self.origin_text()));
                    return self.image_done(&key, false);
                }
                if let Some(i) = self.images.get_mut(&key) {
                    i.clean = clean;
                }
                b.set_density(1.0, crate::pictures::density(&key));
                if !clean {
                    b.turned = 0;
                }
                self.res.add_image(&key, b);
                if !r.body.is_empty() {
                    crate::moving::add(&mut self.res, &key, *r);
                }
                self.mark(Dirty::Layout);
                self.image_done(&key, true);
            }
            (Kind::Image(key), _) => self.image_done(&key, false),
            (Kind::External(key), Ok(Payload::Response(r))) => self.add_external(key, r),
            (Kind::Font(url), result) => {
                let data = match result {
                    Ok(Payload::Font(d)) => Some(d),
                    _ => None,
                };
                self.web_fonts.receive(&url, data);
                self.js.vitals.refonted = true;
                self.refonted = true;
                self.mark(if self.font_units_told.get() { Dirty::Style } else { Dirty::Some });
            }
            _ => {}
        }
    }

    /// Requests the web fonts the page's text needs.
    pub(crate) fn collect_fonts(&mut self, restyled: bool) {
        if restyled {
            let some = self.just_styled.take();
            self.web_fonts.find_needed(&self.doc, &self.styles, some);
        }
        let missing = self.web_fonts.missing(&self.env.fonts.borrow());
        for u in missing {
            let (address, wishes) = rustium_css::tokenizer::wishes(&u);
            let sent = self.base.join(address).is_ok_and(|url| {
                let cors = self.heed(&wishes).unwrap_or(Cors::No);
                self.request_as(Kind::Font(u.clone()), url, "*/*", cors)
            });
            if !sent {
                self.web_fonts.receive(&u, None);
            }
        }
    }

    /// Sets what page a script sees as the one that led here.
    pub fn set_referrer(&mut self, url: &str) {
        self.referrer = url.to_string();
    }
    pub(crate) fn log(&mut self, level: &'static str, text: &str) {
        self.console.push((level, text.to_string()));
    }

    fn storage_key(&self) -> String {
        if self.url.scheme == "file" { "file://".to_string() } else { self.storage_place() }
    }
    pub(crate) fn storage(&self, local: bool) -> Rc<RefCell<Storage>> {
        self.env.sweep();
        let all = if local { &self.env.local } else { &self.env.session };
        let key = self.storage_key();
        let new = || Rc::new(RefCell::new(if local { Storage::saved(&key) } else { Storage::default() }));
        all.borrow_mut().entry(key.clone()).or_insert_with(new).clone()
    }
    /// Tells other documents of a change of a storage area.
    pub(crate) fn storage_changed(&self, local: bool, key: Option<String>, old: Option<String>, new: Option<String>) {
        if old == new && key.is_some() {
            return;
        }
        let mut all = self.env.changes.borrow_mut();
        all.push_back(Rc::new(StorageChange { by: self.load, area: self.storage_key(), local, key, old, new, url: self.url.to_string() }));
        if all.len() > 500 {
            all.pop_front();
        }
        self.env.changed.set(self.env.changed.get() + 1);
    }
    pub(crate) fn has_storage_news(&self) -> bool {
        self.storage_seen != self.env.changed.get()
    }
    /// The changes that others have made since the last time.
    pub(crate) fn storage_news(&mut self) -> Vec<Rc<StorageChange>> {
        let new = self.env.changed.get() - std::mem::replace(&mut self.storage_seen, self.env.changed.get());
        let all = self.env.changes.borrow();
        let area = self.storage_key();
        let from = all.len().saturating_sub(new as usize);
        all.iter().skip(from).filter(|c| c.by != self.load && c.area == area).cloned().collect()
    }

    /// `n` is the root of what belongs to `document`.
    pub(crate) fn note_xml(&mut self, n: NodeId, document: NodeId) {
        if self.is_xml(document) {
            self.doc.xml.insert(n);
        } else if !self.doc.xml.is_empty() {
            self.doc.xml.remove(&n);
        }
    }
    pub(crate) fn is_xml(&self, document: NodeId) -> bool {
        self.documents.get(&document).is_some_and(|d| is_xml(&d.mime))
    }
    /// The name of the encoding of the page.
    pub(crate) fn charset(&self) -> &'static str {
        self.info.charset
    }
    /// The address that a text in the document stands for.
    pub(crate) fn resolve(&self, url: &str) -> Result<Url, rustium_url::ParseError> {
        let encode = crate::encoding::query_encoder(self.info.charset);
        Url::parse_encoding(url, Some(&self.base), encode.as_ref().map(|e| e as _))
    }
    /// Works out the base URL again.
    pub(crate) fn rebase(&mut self) {
        let usual = self.fallback_base.as_ref().unwrap_or(&self.url).clone();
        let mut base = base_url(&self.doc, &usual, &self.url);
        if base != self.base && base != usual && !self.may_use(Use::BaseUri, &base, &base, &Asker::default()) {
            base = usual;
        }
        self.base = base;
    }

    /// Ends everything that goes on, as the document will not be seen again.
    pub(crate) fn stop(&mut self) {
        self.parser = None;
        self.tasks.clear();
        self.after.clear();
        self.actions.clear();
        self.aside.clear();
        (self.pending, self.background, self.pending_sheets) = (0, 0, 0);
        self.js.timers.stop();
        self.js.scripts.finish();
        self.js.fetches.clear();
        self.js.sockets.clear();
        self.js.carriers.clear();
        self.media.clear();
        self.js.workers.clear();
        self.js.ports = Default::default();
        self.locks = Default::default();
        self.files = Default::default();
        self.cookie_news = Default::default();
        self.device = Default::default();
        self.js.blobs = Default::default();
        self.load = LoadId(u64::MAX);
        self.layout = None;
        self.places.take();
    }

    pub(crate) fn quirks(&self) -> bool {
        self.doc.quirks == rustium_dom::QuirksMode::Quirks
    }

    pub(crate) fn mark(&mut self, d: Dirty) {
        self.unsettled = true;
        if d > self.dirty {
            self.dirty = d;
        }
    }

    // ---- rendering ----------------------------------------------------

    pub fn set_viewport(&mut self, v: Viewport) {
        let v = Viewport { no_script: !self.scripting, schemes: self.viewport.schemes, ..v };
        if v != self.viewport {
            self.viewport = v;
            if self.around.is_empty() {
                crate::hints::note_window(&self.viewport);
            }
            self.refitted = true;
            self.dirty = Dirty::Sheets;
        }
    }

    /// Brings styles up to date.
    pub(crate) fn restyle(&mut self) {
        // Few selects change their look, and not often.
        for _ in 0..4 {
            self.restyle_once();
            if !self.switch_pickers() {
                break;
            }
        }
    }
    fn restyle_once(&mut self) {
        self.resheet();
        if self.doc.has_math && !self.knows_math {
            self.dirty = Dirty::Sheets;
        }
        if self.dirty >= Dirty::Some && self.stylist.as_ref().is_some_and(|s| s.asks_for(VALIDITY)) {
            self.refresh_validity();
        }
        if self.dirty < Dirty::Some && self.stylist.is_some() {
            if !self.motion.moved.is_empty() {
                self.restyle_moved();
            }
            return;
        }
        if self.dirty == Dirty::Some && self.stylist.is_some() && self.restyle_touched() {
            // Some animations of other elements may have ended with it.
            if !self.motion.moved.is_empty() {
                self.restyle_moved();
            }
            return;
        }
        if self.dirty == Dirty::Sheets || self.stylist.is_none() {
            let sheets: Vec<Rc<Stylesheet>> = self.sheets();
            self.web_fonts.set_rules(&sheets, &self.viewport);
            let mut stylist = Stylist::new(&sheets, self.viewport, self.quirks(), self.doc.has_math, self.is_xml(self.doc.page));
            self.knows_math = self.doc.has_math;
            self.add_shadow_sheets(&mut stylist);
            if let Some(old) = self.stylist.take() {
                stylist.containers.sizes = old.containers.sizes;
                stylist.containers.states = old.containers.states;
            }
            if stylist.asks_for(VALIDITY) {
                self.refresh_validity();
            }
            self.stylist = Some(stylist);
        }
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let units = PageUnits::new(&mut fonts);
        self.refonted = false;
        self.style_all(&units, false);
        drop(units);
        drop(fonts);
        self.collect_backgrounds();
        self.collect_externals();
        self.collect_fonts(true);
        self.touched.clear();
        self.dirty = Dirty::Layout;
    }

    /// Styles what has been touched. Returns false if that is not enough.
    fn restyle_touched(&mut self) -> bool {
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let units = PageUnits::new(&mut fonts);
        if std::mem::take(&mut self.refonted) {
            let Some(stylist) = &self.stylist else { return false };
            // Units like `rex` are in nobody's style.
            let look = stylist.root_look();
            stylist.note_root(self.doc.document_element().and_then(|r| self.styles.get(r)).map(|s| &**s), &units);
            if stylist.root_look() != look {
                return false;
            }
            self.styles.all().filter(|(_, s)| s.by_font).for_each(|(n, _)| self.touched.mark(n, false));
        }
        let mut swaps = None;
        let done = self.style_touched(&units, false, Some(&mut swaps).filter(|_| !self.unsettled));
        drop(units);
        drop(fonts);
        if done {
            self.collect_backgrounds();
            self.collect_externals();
            self.collect_fonts(true);
            if self.dirty <= Dirty::Some {
                self.dirty = Dirty::Layout;
                if let Some(swaps) = swaps.filter(|_| !self.unsettled) {
                    self.repaint(swaps);
                }
            }
        }
        done
    }

    /// Takes note of a change that styles may depend on. `f` gets the rules
    /// that tell what it affects.
    pub(crate) fn touch(&mut self, f: impl FnOnce(&Stylist, &mut rustium_css::Touched, &Document)) {
        if self.dirty >= Dirty::Style {
            return;
        }
        self.unsettled = true;
        match &self.stylist {
            Some(s) => {
                f(s, &mut self.touched, &self.doc);
                self.dirty = Dirty::Some;
            }
            None => self.dirty = Dirty::Style,
        }
    }
    /// The same for what matters to nothing but styles.
    pub(crate) fn touch_styles(&mut self, f: impl FnOnce(&Stylist, &mut rustium_css::Touched, &Document)) {
        if self.dirty >= Dirty::Style {
            return;
        }
        let Some(s) = &self.stylist else { return self.touch(f) };
        f(s, &mut self.touched, &self.doc);
        if self.dirty != Dirty::Some && !self.touched.is_empty() {
            self.unsettled |= self.dirty == Dirty::Layout;
            self.dirty = Dirty::Some;
        }
    }
    /// Gives the boxes other styles that differ only in how they are painted,
    /// unless some of the boxes cannot be found.
    fn repaint(&mut self, swaps: Vec<rustium_css::Swap>) {
        if !swaps.is_empty() {
            if !self.placed.is_empty() || self.zoomed.is_some() || swaps.iter().any(|s| s.new.raw("offset-path").is_some()) {
                return;
            }
            let mut swaps = swaps;
            for s in swaps.iter_mut().filter(|s| s.of.is_none()) {
                // The boxes of buttons and the like have their own idea of what
                // they are.
                if !self.doc.element(s.node).is_some_and(|e| matches!(e.name.as_str(), "button" | "input" | "select" | "textarea" | "meter" | "progress" | "fieldset")) {
                    continue;
                }
                let Some((f, ..)) = self.fragment_of(s.node) else { continue };
                let like = |to: &rustium_css::ComputedStyle| rustium_css::ComputedStyle { display: f.style.display, ..to.clone() };
                if !Rc::ptr_eq(&f.style, &s.old) && s.old.display == s.new.display && *f.style == like(&s.old) {
                    (s.old, s.new) = (f.style.clone(), Rc::new(like(&s.new)));
                }
            }
            let Some(l) = &mut self.layout else { return };
            let mut all = Vec::with_capacity(swaps.len());
            for s in &swaps {
                let Some(pairs) = self.kept.pairs(&s.old, &s.new) else { return };
                all.push(((s.node, s.of), pairs));
            }
            if !crate::motion::swap_in(l, &all.iter().map(|(k, p)| (*k, &**p)).collect()) {
                return;
            }
            for ((n, of), pairs) in all {
                self.kept.swap_one(n, of, pairs);
            }
            self.rects.replace(None);
            self.generation += 1;
            self.canvas_changed = true;
        }
        self.dirty = Dirty::Clean;
    }
    pub(crate) fn touch_children(&mut self, parent: NodeId, nodes: &[NodeId], gone: bool) {
        self.touch(|s, t, doc| s.touch_children(t, doc, parent, nodes, gone));
    }
    pub(crate) fn touch_feature(&mut self, n: NodeId, f: Feature) {
        self.touch(|s, t, _| s.touch(t, n, f));
    }
    /// The elements with a state have changed.
    pub(crate) fn touch_states(&mut self, old: &[NodeId], new: &[NodeId], f: Feature) {
        let l: Vec<NodeId> = old.iter().filter(|n| !new.contains(n)).chain(new.iter().filter(|n| !old.contains(n))).copied().collect();
        l.into_iter().for_each(|n| self.touch_styles(|s, t, _| s.touch(t, n, f.clone())));
    }

    /// Styles only what animations have changed.
    fn restyle_moved(&mut self) {
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let units = PageUnits::new(&mut fonts);
        let done = self.style_moved(&units);
        drop(units);
        drop(fonts);
        if !done || self.dirty == Dirty::Some && std::mem::replace(&mut self.flipping, true) {
            self.dirty = Dirty::Style;
            self.restyle();
        } else if self.dirty == Dirty::Some {
            self.restyle();
            self.flipping = false;
        } else if self.dirty == Dirty::Layout {
            self.collect_backgrounds();
            self.collect_externals();
        }
        self.just_styled = None;
    }

    pub(crate) fn match_context(&self) -> MatchContext {
        MatchContext {
            anchor: Default::default(),
            hovered: self.hovered.clone(),
            active: self.active.clone(),
            focused: self.focused,
            focus_visible: self.focus_visible,
            target: self.target,
            scope: Default::default(),
            upgraded: self.js.custom.upgraded.clone(),
            log: None,
            carousels: self.carousel.now.clone(),
            part: Default::default(),
            visited: self.visited(),
            within_visited: Default::default(),
        }
    }

    /// Tells links to where the user has been from others.
    fn visited(&self) -> Option<Rc<dyn Fn(&Document, NodeId) -> bool>> {
        let (url, base) = (self.url.clone(), std::cell::OnceCell::new());
        Some(Rc::new(move |doc, n| {
            let Some(href) = doc.element(n).and_then(rustium_css::selector::link_address) else { return false };
            let base: &Url = base.get_or_init(|| base_url(doc, &url, &url));
            base.join(href.trim()).is_ok_and(|u| crate::places::has_been(&u))
        }))
    }

    /// Brings styles and layout up to date.
    pub fn update(&mut self) {
        self.update_once();
        // Timelines go by the layout, and styles by them.
        if (self.motion.unguided || self.motion.is_guided() && self.guided_by != self.generation) && self.guide() {
            self.update_once();
        }
        self.guided_by = self.generation;
        // Buttons and markers show how far along something is.
        for _ in 0..3 {
            if !self.turn_carousels() {
                break;
            }
            self.update_once();
        }
    }
    fn update_once(&mut self) {
        if self.dirty < Dirty::Some && !self.motion.moved.is_empty() {
            self.restyle();
        }
        if self.dirty == Dirty::Clean {
            return;
        }
        let begin = std::time::Instant::now();
        self.restyle();
        // Often it turns out that nothing is anywhere else.
        if self.dirty == Dirty::Clean && self.layout.is_some() && !self.seek_fragment {
            return;
        }
        self.collect_fonts(false);
        let styled = begin.elapsed().as_secs_f64() * 1000.0;
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let (w, h) = (self.viewport.width, self.viewport.height);
        let size = if self.no_bars { 0.0 } else { self.env.scrollbar.get() };
        self.bars.size = size;
        self.bars.scrolls.clone_from(&self.scroll.elements);
        self.bars.page_scroll = self.scroll.page;
        self.bars.editing = self.focused.filter(|&n| crate::forms::is_text_field(&self.doc, n) || self.doc.is_html(n, "textarea") || crate::interact::is_editable(self, n));
        let anchors = self.drop_anchors();
        // Styles can depend on the sizes of containers, and those on styles.
        for _ in 0..12 {
            self.lay_out(&mut fonts, size, w, h);
            let places = self.picker_places();
            if places != self.bars.anchored {
                self.bars.anchored = places;
                self.lay_out(&mut fonts, size, w, h);
            }
            let changed = self.measure_containers();
            if changed == Some(Vec::new()) {
                break;
            }
            let units = PageUnits::new(&mut fonts);
            // Only what is in these can look different now.
            self.touched.clear();
            changed.iter().flatten().for_each(|&n| self.touched.mark(n, true));
            if changed.is_none() || !self.style_touched(&units, true, None) {
                self.style_all(&units, true);
            }
            drop(units);
            self.collect_backgrounds();
        }
        drop(fonts);
        self.dirty = Dirty::Clean;
        self.unsettled = false;
        self.generation += 1;
        self.states_due = true;
        self.rects.replace(None);
        if self.seek_fragment && self.is_ready() {
            self.seek_fragment = self.parser.is_some() || !self.is_all_found();
            match self.back_to.take() {
                Some((x, y)) => self.scroll_to(x, y),
                None => self.scroll_to_fragment(),
            }
            if self.veiled.is_some() {
                self.tasks.push_back(Task::Reveal);
            }
        }
        self.weigh_anchors(anchors);
        self.clamp_scroll();
        self.clamp_elements();
        self.stick();
        self.snap_again();
        self.note_skipping();
        self.show_new();
        let all = begin.elapsed().as_secs_f64() * 1000.0;
        TIMES.set((TIMES.get().0 + styled, TIMES.get().1 + all - styled));
    }

    /// What is in a box may have got smaller since it was scrolled.
    fn clamp_elements(&mut self) {
        // What does not scroll any more may do so again.
        let scrolls = |n: &NodeId| self.styles.get(*n).is_some_and(|s| s.is_scroll_container() || s.own_look == rustium_css::style::Appearance::TextField);
        let still: Vec<NodeId> = self.scroll.elements.iter().filter(|(n, at)| **at != (0.0, 0.0) && !scrolls(n) && self.styles.get(**n).is_some()).map(|e| *e.0).collect();
        let back: Vec<NodeId> = self.still.keys().filter(|n| scrolls(n)).copied().collect();
        for n in still {
            self.still.extend(self.scroll.elements.insert(n, (0.0, 0.0)).map(|at| (n, at)));
        }
        for n in back {
            let at = self.still.remove(&n).unwrap_or_default();
            if self.scroll.elements.get(&n).is_none_or(|s| *s == (0.0, 0.0)) {
                self.scroll.elements.insert(n, at);
            }
        }
        fn visit(f: &Fragment, all: &HashMap<NodeId, (f32, f32)>, out: &mut Vec<(NodeId, (f32, f32))>) {
            if let Some((n, old)) = f.node.filter(|_| !f.style.skipped).and_then(|n| Some((n, *all.get(&n)?))) {
                if matches!(f.kind, FragmentKind::Box) {
                    let r = rustium_paint::scroll_range(f);
                    let new = (old.0.clamp(r.x0, r.x1), old.1.clamp(r.y0, r.y1));
                    if new != old {
                        out.push((n, new));
                    }
                }
            }
            f.children.iter().for_each(|c| visit(c, all, out));
        }
        let mut out = Vec::new();
        if let Some(l) = self.layout.as_ref().filter(|_| self.scroll.elements.values().any(|s| *s != (0.0, 0.0))) {
            visit(l, &self.scroll.elements, &mut out);
        }
        for (n, new) in out {
            self.scroll.elements.insert(n, new);
            self.scrolled(Some(n));
        }
    }

    /// Moves sticky boxes to where they belong now.
    fn stick(&mut self) {
        let view = self.port();
        if let Some(l) = &mut self.layout {
            self.has_sticky = rustium_layout::stick(l, Default::default(), &self.scroll.elements, self.scroll.page, view);
            self.rects.replace(None);
        }
    }

    /// Boxes that others place stay with the styles they have now, as long as
    /// they can.
    pub(crate) fn keep_places(&mut self) {
        if self.placed.is_empty() && self.bars.tried.is_empty() {
            return;
        }
        self.bars.tried.retain(|of, _| self.placed.iter().any(|p| p.of == *of));
        for p in &self.placed {
            if let Some(t) = p.used.as_ref().filter(|_| p.fits) {
                self.bars.tried.insert(p.of, t.clone());
            }
        }
    }

    /// Whether styles depend on the layout.
    pub(crate) fn follows_layout(&self) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.containers.follow_layout())
    }

    /// How much larger an element is shown than its styles say, by `zoom`.
    pub(crate) fn zoom_of(&self, n: NodeId) -> f32 {
        if self.zoomed.is_some() { self.styles.zoom_of(&self.doc, n) } else { 1.0 }
    }

    /// Notes that something was scrolled from one place to another, not just
    /// to a place.
    pub(crate) fn note_way(&mut self, at: Option<NodeId>, from: (f32, f32), to: (f32, f32)) {
        let way = self.ways.entry(at).or_default();
        for (w, d) in way.iter_mut().zip([to.0 - from.0, to.1 - from.1]) {
            if d != 0.0 {
                *w = d;
            }
        }
        self.states_due = true;
    }
    /// Whether a frame has to look at the scrolling again.
    pub(crate) fn wonders(&self) -> bool {
        self.states_due && self.stylist.as_ref().is_some_and(|s| s.containers.asks_scrolling())
    }
    /// Looks at what queries ask about scrolling. Returns whether styles have
    /// to follow.
    pub(crate) fn look_at_scrolling(&mut self) -> bool {
        if !std::mem::take(&mut self.states_due) {
            return false;
        }
        let Some(watched) = self.stylist.as_ref().map(|s| s.containers.watched()) else { return false };
        let mut now: HashMap<NodeId, rustium_css::container::ScrollState> = HashMap::default();
        if !watched.is_empty() {
            fn visit(f: &Fragment, watched: &[NodeId], visitor: &mut dyn FnMut(NodeId, &Fragment)) {
                if let Some(n) = f.node.filter(|n| watched.contains(n)) {
                    visitor(n, f);
                }
                f.children.iter().chain(f.foreign.iter()).for_each(|c| visit(c, watched, visitor));
            }
            let sides = |r: Rect, at: (f32, f32), on: (Overflow, Overflow)| {
                let (x, y) = (on.0 != Overflow::Hidden, on.1 != Overflow::Hidden);
                [y && at.1 > r.y0 + 0.5, x && at.0 < r.x1 - 0.5, y && at.1 < r.y1 - 0.5, x && at.0 > r.x0 + 0.5]
            };
            let scrolled = |at: Option<NodeId>| self.ways.get(&at).map_or([false; 4], |w| [w[1] < 0.0, w[0] > 0.0, w[1] > 0.0, w[0] < 0.0]);
            let root = self.doc.document_element();
            let mut look = |n: NodeId, f: &Fragment| {
                let s = now.entry(n).or_default();
                let (x, y) = f.stuck;
                s.stuck = [y > 0.0, x < 0.0, y < 0.0, x > 0.0];
                if Some(n) == root {
                    s.scrollable = sides(self.scroll_range(), self.scroll.page, self.styles.overflow);
                    s.scrolled = scrolled(None);
                } else if f.style.is_scroll_container() && matches!(f.kind, FragmentKind::Box) {
                    let at = self.scroll.elements.get(&n).copied().unwrap_or_default();
                    s.scrollable = sides(rustium_paint::scroll_range(f), at, (f.style.overflow_x, f.style.overflow_y));
                    s.scrolled = scrolled(Some(n));
                }
            };
            if let Some(l) = &self.layout {
                visit(l, &watched, &mut look);
            }
            for n in watched {
                let on = self.snaps.holds(n);
                if on != [false; 2] {
                    now.entry(n).or_default().snapped = on;
                }
            }
        }
        let Some(stylist) = &mut self.stylist else { return false };
        let old = std::mem::replace(&mut stylist.containers.states, now);
        let states = &stylist.containers.states;
        let of = |all: &HashMap<NodeId, rustium_css::container::ScrollState>, n: &NodeId| all.get(n).copied().unwrap_or_default();
        let changed: Vec<NodeId> = old.keys().chain(states.keys()).filter(|n| of(&old, n) != of(states, n)).copied().collect();
        changed.iter().for_each(|&n| self.touched.mark(n, true));
        if !changed.is_empty() {
            self.mark(Dirty::Some);
        }
        !changed.is_empty()
    }

    /// Brings styles up to date, for which the layout may be needed.
    pub(crate) fn settle_styles(&mut self) {
        self.restyle();
        if self.follows_layout() || self.motion.unguided || !self.styles.carousels.is_empty() {
            self.update();
        }
    }

    /// The value of a control has changed, or whether it is checked.
    pub(crate) fn control_changed(&mut self, n: NodeId) {
        self.touch(|s, t, _| {
            t.mark(n, false);
            s.touch(t, n, Feature::State);
        });
        self.mark(Dirty::Layout);
    }

    /// Notes how large the query containers are. Returns whether styles have
    /// to be worked out again.
    /// The containers whose size has changed, or nothing if more has.
    fn measure_containers(&mut self) -> Option<Vec<NodeId>> {
        if !self.follows_layout() {
            return Some(Vec::new());
        }
        fn visit(f: &Fragment, all: &rustium_css::container::Containers, out: &mut HashMap<NodeId, (f32, f32)>) {
            if let Some(n) = f.node.filter(|&n| matches!(f.kind, FragmentKind::Box | FragmentKind::Replaced(_)) && all.is_container(n)) {
                let s = &f.style;
                let (h, v) = (s.border(LEFT) + s.border(RIGHT) + f.padding[LEFT] + f.padding[RIGHT] + f.bars[LEFT] + f.bars[RIGHT], s.border(TOP) + s.border(BOTTOM) + f.padding[TOP] + f.padding[BOTTOM] + f.bars[TOP] + f.bars[BOTTOM]);
                out.entry(n).or_insert(((f.w - h).max(0.0) / s.zoom, (f.h - v).max(0.0) / s.zoom));
            }
            f.children.iter().chain(f.foreign.iter()).for_each(|c| visit(c, all, out));
        }
        let mut sizes = HashMap::default();
        let stylist = self.stylist.as_mut()?;
        if let Some(l) = &self.layout {
            visit(l, &stylist.containers, &mut sizes);
        }
        let mut fallbacks = HashMap::default();
        for p in self.placed.iter().filter(|p| p.of.1.is_none()) {
            if let Some((list, i)) = p.used.as_ref().filter(|u| u.1 > 0) {
                let item = rustium_css::selector::split_commas(list).get(i - 1).map(|t| rustium_css::parser::trim(t).into());
                fallbacks.extend(item.map(|t| (p.of.0, t)));
            }
        }
        let same = fallbacks == stylist.containers.fallbacks;
        let old = &stylist.containers.sizes;
        let changed = sizes.iter().filter(|(n, s)| old.get(n) != Some(s)).map(|e| *e.0).chain(old.keys().filter(|n| !sizes.contains_key(n)).copied()).collect();
        stylist.containers.sizes = sizes;
        stylist.containers.fallbacks = fallbacks;
        same.then_some(changed)
    }

    /// Lays out the page, with the scroll bars that it needs.
    fn lay_out(&mut self, fonts: &mut FontContext, size: f32, w: f32, h: f32) {
        self.have_icon();
        self.zoomed = self.styles.zoomed(&self.doc);
        // A page with this much in it will need one, which saves doing it all twice.
        if self.layout.is_none() && size > 0.0 && self.page_bars == [0.0; 2] && self.doc.len() > 3000 && matches!(self.styles.overflow.1, Overflow::Visible | Overflow::Auto) {
            let root = self.doc.document_element().and_then(|r| self.styles.get(r));
            self.page_bars[0] = root.filter(|r| !r.is_vertical()).map_or(0.0, |r| r.bar_width(size));
        }
        for pass in 0..5 {
            let images = |u: &str| match u.strip_prefix("frame:") {
                Some(n) => self.framed.get(&NodeId(n.parse().ok()?)).copied(),
                None => self.res.images.get(u).map(|b| b.outline()),
            };
            let shapes = |f: &rustium_layout::Fragment| {
                // Images of other sites must not be measured.
                match f.style.shape_image() {
                    Some(Image::Url(u)) if self.images.get(&*u).is_some_and(|i| !i.clean) => None,
                    _ => rustium_paint::float_shape(f, &self.res),
                }
            };
            let (pw, ph) = ((w - self.page_bars[0]).max(0.0), (h - self.page_bars[1]).max(0.0));
            let styles = self.zoomed.as_ref().unwrap_or(&self.styles);
            self.places.take();
            self.rect_asks.set(0);
            let old = self.layout.take();
            self.layout = if self.boxless {
                self.placed.clear();
                None
            } else {
                layout_document(&self.doc, styles, fonts, &images, &shapes, &self.bars, &mut self.placed, pw, ph, &mut self.kept, old)
            };
            if !self.boxless && CHECKS.with(|c| *c) {
                let again = layout_document(&self.doc, styles, fonts, &images, &shapes, &self.bars, &mut self.placed, pw, ph, &mut Default::default(), None);
                if let Some(d) = self.layout.as_ref().zip(again.as_ref()).and_then(|(a, b)| rustium_layout::difference(a, b)) {
                    eprintln!("layout differs: {d}");
                }
            }
            if let Some(l) = &mut self.layout {
                rustium_paint::place_on_paths(l, (&self.doc, self.zoomed.as_ref().unwrap_or(&self.styles)));
            }
            if size == 0.0 {
                self.page_bars = [0.0; 2];
                break;
            }
            let (mut page, mut elements) = self.needed_bars();
            // Bars only come, so that this ends.
            if pass > 1 {
                page = [page[0].max(self.page_bars[0]), page[1].max(self.page_bars[1])];
                for (&n, on) in &self.bars.elements {
                    let e = elements.entry(n).or_default();
                    *e = [e[0] | on[0], e[1] | on[1]];
                }
            }
            if page == self.page_bars && elements == self.bars.elements {
                break;
            }
            (self.page_bars, self.bars.elements) = (page, elements);
        }
    }

    /// Which scroll bars the current layout asks for.
    fn needed_bars(&self) -> ([f32; 2], HashMap<NodeId, [bool; 2]>) {
        fn visit(f: &Fragment, out: &mut HashMap<NodeId, [bool; 2]>) {
            let s = &f.style;
            if let Some(n) = f.node.filter(|_| s.is_scroll_container() && matches!(f.kind, FragmentKind::Box)) {
                let max = rustium_paint::scroll_range(f);
                let on = |o, max: f32| o == Overflow::Scroll || (o == Overflow::Auto && max > 0.5);
                let on = [on(s.overflow_y, max.h()), on(s.overflow_x, max.w())];
                if on != [false; 2] {
                    out.insert(n, on);
                }
            }
            if f.children.has(marks::SCROLLS) {
                f.children.iter().for_each(|c| visit(c, out));
            }
        }
        let mut out = HashMap::default();
        let Some(l) = &self.layout else { return ([0.0; 2], out) };
        visit(l, &mut out);
        let (x, y) = self.styles.overflow;
        let all = self.page_area(l);
        let root = self.doc.document_element().and_then(|r| self.styles.get(r));
        let wide = root.map_or(self.bars.size, |r| r.bar_width(self.bars.size));
        let on = |o, more: bool| match o {
            Overflow::Scroll => wide,
            Overflow::Hidden | Overflow::Clip => 0.0,
            _ => if more { wide } else { 0.0 },
        };
        let kept = y != Overflow::Clip && root.is_some_and(|r| r.gutters().0 && !r.is_vertical());
        let v = on(y, all.h() > self.viewport.height - self.page_bars[1] + 0.5).max(if kept { wide } else { 0.0 });
        ([v, on(x, all.w() > self.viewport.width - self.page_bars[0] + 0.5)], out)
    }
    /// The size of the viewport without scroll bars.
    pub fn port(&self) -> (f32, f32) {
        ((self.viewport.width - self.page_bars[0]).max(0.0), (self.viewport.height - self.page_bars[1]).max(0.0))
    }
    /// The bars that scroll the page.
    pub fn page_scrollbars(&self) -> Vec<Bar> {
        let ((w, h), range) = (self.port(), self.scroll_range());
        let [v, b] = self.page_bars;
        let mut out = Vec::new();
        if v > 0.0 {
            out.push(Bar::new(None, true, Rect::new(w, 0.0, v, h), self.scroll.page.1, (range.y0, range.y1)));
        }
        if b > 0.0 {
            out.push(Bar::new(None, false, Rect::new(0.0, h, w, b), self.scroll.page.0, (range.x0, range.x1)));
        }
        out
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Supplies an image directly, for the browser's own interface.
    pub fn add_image(&mut self, key: &str, b: Bitmap) {
        self.res.add_image(key, b);
        self.mark(Dirty::Layout);
    }

    /// The nearest `id` around a point.
    pub fn id_at(&mut self, x: f32, y: f32) -> Option<String> {
        let node = self.hit(x, y).node;
        self.ancestors(node).into_iter().find_map(|n| self.doc.attr(n, "id").map(str::to_string))
    }

    /// How much room the content takes, however small the viewport.
    pub(crate) fn content(&self) -> (f32, f32) {
        self.layout.as_ref().and_then(|l| l.children.first()).map_or((0.0, 0.0), |r| {
            (content_area(r).x1.max(r.w), r.h)
        })
    }

    /// The size of the whole scrollable page in CSS pixels.
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.port();
        self.layout.as_ref().map_or((w, h), |l| {
            let all = self.page_area(l);
            (all.w().max(w), all.h().max(h))
        })
    }
    /// What there is to see of the page, relative to where it starts out.
    fn page_area(&self, l: &Fragment) -> Rect {
        let ((w, h), all) = (self.port(), content_area(l));
        let (left, up) = l.style.text.course().backwards();
        Rect {
            x0: if left { all.x0 } else { 0.0 },
            y0: if up { all.y0 } else { 0.0 },
            x1: if left { w } else { all.x1 },
            y1: if up { h } else { all.y1 },
        }
    }
    /// How far the page can scroll in each direction.
    pub fn scroll_range(&self) -> Rect {
        let Some(l) = self.layout.as_ref() else { return Rect::new(0.0, 0.0, 0.0, 0.0) };
        let ((w, h), all) = (self.port(), self.page_area(l));
        // Scripts can move even what is hidden.
        Rect { x0: all.x0, y0: all.y0, x1: (all.x1 - w).max(0.0), y1: (all.y1 - h).max(0.0) }
    }

    pub(crate) fn scene<'a>(&'a self, layout: &'a Fragment) -> Scene<'a> {
        Scene { doc: &self.doc, page: layout, styles: self.zoomed.as_ref().unwrap_or(&self.styles), scroll: &self.scroll, scale: self.viewport.scale, highlights: HashMap::default(), hidden: self.shown_elsewhere(), held: self.held(), order: None }
    }

    /// Whether an image could not be loaded.
    pub(crate) fn image_failed(&self, url: &str) -> bool {
        self.images.get(url).is_some_and(|i| i.loaded == Some(false))
    }

    /// The size of an element's content box.
    pub(crate) fn content_size(&self, n: NodeId) -> Option<(f32, f32)> {
        let (f, ..) = self.fragment_of(n)?;
        let sides = |a: usize, b: usize| f.style.border(a) + f.style.border(b) + f.padding[a] + f.padding[b];
        Some(((f.w - sides(1, 3)).max(0.0), (f.h - sides(0, 2)).max(0.0)))
    }
    /// The corner of an element's content box, in viewport coordinates.
    pub(crate) fn content_origin(&self, n: NodeId) -> Option<(f32, f32)> {
        let (f, ..) = self.fragment_of(n)?;
        let r = self.rect_of(n)?;
        let side = |i: usize| f.style.border(i) + f.padding[i];
        Some((r.x0 + side(3) - self.scroll.page.0, r.y0 + side(0) - self.scroll.page.1))
    }

    pub fn paint(&mut self, canvas: &mut Canvas) {
        // Pages without anything on them and those that are held are pixels.
        if self.layout.is_none() || self.transition.holds() {
            canvas.pixels.fill([255; 4]);
            self.drawn.forget();
            return self.paint_with(canvas, paint);
        }
        // What is drawn is found out first, and then drawn where it changed.
        canvas.record();
        let popup = self.popup.take();
        self.paint_with(canvas, paint);
        let k = self.viewport.scale;
        self.drawn.finish(canvas, (self.scroll.page.1 * k).round() as i32);
        self.popup = popup;
        self.paint_popup(canvas);
    }
    fn paint_popup(&mut self, canvas: &mut Canvas) {
        if let Some(mut p) = self.popup.take() {
            p.paint(canvas, self.viewport.scale);
            self.popup = Some(p);
        }
    }
    /// What was drawn last with WebGL, even if the page counts it as gone.
    pub(crate) fn canvas_shown(&self, n: NodeId) -> Option<(Rc<rustium_paint::Bitmap>, bool)> {
        self.canvases.get(&n)?.shown()
    }
    /// Paints without a backdrop.
    pub(crate) fn paint_over(&mut self, canvas: &mut Canvas) {
        self.paint_with(canvas, rustium_paint::paint_over);
    }
    /// After a frame, contexts of WebGL count as shown, whether or not
    /// anybody looks at the page.
    pub(crate) fn show_contexts(&self) {
        for (n, s) in &self.canvases {
            if s.expires() || self.doc.is_connected(*n) && self.styles.get(*n).is_some() {
                s.show();
            }
        }
    }
    fn paint_with(&mut self, canvas: &mut Canvas, paint: fn(&Scene, &mut Canvas, &mut FontContext, &mut Resources)) {
        if self.paint_held(canvas) {
            return;
        }
        self.keep_places();
        if std::mem::take(&mut self.canvas_changed) {
            for (n, s) in &self.canvases {
                if let Some(b) = s.take_changes() {
                    self.res.set_canvas(&format!("canvas:{}", n.0), b);
                }
            }
        }
        self.shoot_new();
        let mut res = std::mem::take(&mut self.res);
        if let Some(l) = &self.layout {
            let mut scene = self.scene(l);
            if self.selected.is_some() || !self.highlights.is_empty() || !self.pointed_at.found.is_empty() {
                scene.highlights = self.highlighted();
            }
            res.times += 1;
            // Scripts may have to draw something for it first.
            let before = (!res.painters.is_empty()).then(|| canvas.pixels.clone());
            paint(&scene, canvas, &mut self.env.fonts.borrow_mut(), &mut res);
            if let Some(before) = before.filter(|_| !res.wanted.is_empty()) {
                drop(scene);
                self.res = res;
                self.draw_wanted();
                res = std::mem::take(&mut self.res);
                canvas.start_again(before);
                if let Some(l) = &self.layout {
                    let mut scene = self.scene(l);
                    if self.selected.is_some() || !self.highlights.is_empty() || !self.pointed_at.found.is_empty() {
                        scene.highlights = self.highlighted();
                    }
                    paint(&scene, canvas, &mut self.env.fonts.borrow_mut(), &mut res);
                }
            }
        }
        self.res = res;
        let bars = self.page_scrollbars();
        if !bars.is_empty() {
            let root = self.doc.document_element().and_then(|r| self.styles.get(r)).cloned().unwrap_or_default();
            Bar::paint_page(&bars, &root, canvas, self.viewport.scale);
        }
        if self.selected.is_some() {
            for r in self.selection_rects(false) {
                canvas.fill_box(&r, self.viewport.scale, [18, 51, 90, 90]);
            }
        }
        if let Some((r, color)) = self.caret_box() {
            canvas.fill_box(&Rect { x1: r.x1.max(r.x0 + 1.0), y1: r.y1.max(r.y0 + 1.0), ..r }, self.viewport.scale, rustium_paint::premultiply(color));
        }
        let caret = self.caret();
        let one = caret.len() == 1 && caret[0].w() <= 1.0;
        for r in caret {
            canvas.fill_box(&r, self.viewport.scale, if one { rustium_paint::premultiply(self.field_caret_color()) } else { [18, 51, 90, 90] });
        }
        self.paint_popup(canvas);
    }

    pub(crate) fn hit(&mut self, x: f32, y: f32) -> Hit {
        if let Some(n) = self.doc.document_element().filter(|_| self.transition.holds()) {
            return Hit { node: Some(n), all: vec![n], boxes: vec![(n, None)], ..Default::default() };
        }
        let mut res = std::mem::take(&mut self.res);
        let mut hit = self.layout.as_ref().map(|l| hit_test(&self.scene(l), x, y, &mut self.env.fonts.borrow_mut(), &mut res)).unwrap_or_default();
        self.res = res;
        hit.node = hit.node.map(|n| self.area_at(n, x, y).unwrap_or(n));
        hit
    }

    /// The border box of an element's first fragment, in page coordinates.
    pub(crate) fn element_rect(&self, n: NodeId) -> Option<Rect> {
        self.fragment_of(n).map(|(f, x, y)| Rect::new(x, y, f.w, f.h))
    }

    /// The transforms that apply inside of an element's first box, and where
    /// its contents begin without them.
    pub(crate) fn content_space(&self, n: NodeId) -> Option<(Space, f32, f32)> {
        struct Look<'a> {
            core: &'a Core,
            styles: &'a rustium_css::StyleTree,
            n: NodeId,
        }
        fn visit(l: &Look, children: &[Fragment], (x, y): (f32, f32), m: &Space) -> Option<(Space, f32, f32)> {
            let (fixed, scroll) = (l.core.scroll.page, &l.core.scroll.elements);
            children.iter().find_map(|c| {
                let (x, y) = if c.fixed { (fixed.0 + c.x, fixed.1 + c.y) } else { (x + c.x, y + c.y) };
                let is_box = !matches!(c.kind, FragmentKind::Text(_) | FragmentKind::Shape(_));
                let r = Rect::new(x, y, c.w, c.h);
                let moved = is_box && c.style.is_transformed() && !matches!(c.kind, FragmentKind::Inline { .. });
                let inner = if moved { m.then(rustium_paint::box_space(c, r)) } else { *m };
                let edge = |i: usize| c.style.border(i) + c.padding[i];
                if is_box && c.node == Some(l.n) {
                    return Some((inner, x + edge(3) - fixed.0, y + edge(0) - fixed.1));
                }
                let scrolled = c.node.filter(|_| is_box).and_then(|n| scroll.get(&n)).copied().unwrap_or_default();
                let below = if is_box && inner != Space::IDENTITY || !c.style.raw.is_empty() { space_below(&c.style, &r, inner) } else { inner };
                let found = visit(l, &c.children, (x - scrolled.0, y - scrolled.1), &below);
                if found.is_some() || c.foreign.is_empty() {
                    return found;
                }
                let content = Rect { x0: x + edge(3), y0: y + edge(0), x1: x + c.w - edge(1), y1: y + c.h - edge(2) };
                let spaces = rustium_paint::foreign_spaces(&l.core.doc, l.styles, c.node?, &content);
                c.foreign.iter().find_map(|k| {
                    let own = spaces.iter().find(|s| Some(s.0) == k.node)?;
                    visit(l, std::slice::from_ref(k), (0.0, 0.0), &below.then(Space::from(own.1)))
                })
            })
        }
        let look = Look { core: self, styles: self.zoomed.as_ref().unwrap_or(&self.styles), n };
        let (m, x, y) = visit(&look, &self.layout.as_ref()?.children, (0.0, 0.0), &Space::IDENTITY)?;
        // Transforms are about places on the page, which has scrolled.
        let (dx, dy) = self.scroll.page;
        Some((Space::translate(-dx, -dy, 0.0).then(m).then(Space::translate(dx, dy, 0.0)), x, y))
    }

    /// The box around an element of a drawing, in its own coordinates.
    pub(crate) fn drawing_box(&mut self, n: NodeId) -> Option<Rect> {
        self.restyle();
        let (w, h) = (self.unit(n, "width", "%") * 100.0, self.unit(n, "height", "%") * 100.0);
        let mut res = std::mem::take(&mut self.res);
        let r = rustium_paint::svg_box(&self.doc, &self.styles, n, (w as f32, h as f32), &mut self.env.fonts.borrow_mut(), &mut res);
        self.res = res;
        r
    }

    /// The bounding box of an element inside of an SVG image, in page coordinates.
    pub(crate) fn shape_rect(&mut self, n: NodeId) -> Option<Rect> {
        if self.doc.element(n)?.ns != rustium_dom::Namespace::Svg {
            return None;
        }
        if self.shapes.as_ref().is_none_or(|s| s.0 != self.generation) {
            self.shapes = Some((self.generation, HashMap::default()));
        }
        let mut all = Vec::new();
        let outer = std::iter::successors(self.doc.flat_parent(n), |&p| self.doc.flat_parent(p)).find(|&p| self.element_rect(p).is_some())?;
        if !self.shapes.as_ref()?.1.contains_key(&outer) {
            let (f, x, y) = self.fragment_of(outer)?;
            if !matches!(f.kind, FragmentKind::Replaced(rustium_layout::Replaced::Svg { .. })) {
                return None;
            }
            let edge = |i: usize| f.style.border(i) + f.padding[i];
            let content = Rect { x0: edge(3), y0: edge(0), x1: f.w - edge(1), y1: f.h - edge(2) };
            let whole = Rect::new(x, y, f.w, f.h);
            let seen = self.rect_of(outer)?;
            let mut res = std::mem::take(&mut self.res);
            let l = rustium_paint::svg_boxes(&self.doc, self.zoomed.as_ref().unwrap_or(&self.styles), outer, &content, &mut self.env.fonts.borrow_mut(), &mut res);
            self.res = res;
            // The image may be scaled and moved as a whole.
            let (sx, sy) = (seen.w() / whole.w().max(1e-6), seen.h() / whole.h().max(1e-6));
            let (px, py) = (seen.x0, seen.y0);
            all.extend(l.into_iter().map(|(n, r)| (n, Rect { x0: px + r.x0 * sx, y0: py + r.y0 * sy, x1: px + r.x1 * sx, y1: py + r.y1 * sy })));
            self.shapes.as_mut()?.1.insert(outer, all.into_iter().collect());
        }
        self.shapes.as_ref()?.1.get(&outer)?.get(&n).copied()
    }

    /// The bounding boxes of the current layout.
    pub(crate) fn rects(&self) -> Rc<HashMap<NodeId, Rect>> {
        self.rects.borrow_mut().get_or_insert_with(|| Rc::new(self.element_rects())).clone()
    }
    /// An element or the page has scrolled.
    pub(crate) fn scrolled(&mut self, n: Option<NodeId>) {
        self.moved(n, true);
    }
    /// The same, where this may not have been all yet.
    pub(crate) fn moved(&mut self, n: Option<NodeId>, end: bool) {
        self.rects.replace(None);
        if self.has_sticky {
            self.stick();
        }
        if !self.bars.anchored.is_empty() || !self.placed.is_empty() {
            self.mark(Dirty::Layout);
        }
        self.generation += 1;
        self.states_due = true;
        if self.scripting {
            let target = Some(n.unwrap_or(self.doc.page));
            for kind in ["scroll", "scrollend"].into_iter().take(1 + end as usize) {
                let same = |t: &Task| matches!(t, Task::Event { target: t, kind: k, .. } if *t == target && *k == kind);
                self.tasks.retain(|t| !same(t));
                self.tasks.push_back(Task::Event { target, kind, bubbles: n.is_none() });
            }
        }
    }

    /// Every piece of text on the page, in viewport coordinates.
    pub(crate) fn text_runs<'a>(&'a self, visit: &mut dyn FnMut(NodeId, Rect, &'a Fragment, &'a TextRun)) {
        fn walk<'a>(f: &'a Fragment, x: f32, y: f32, scroll: &Scroll, visit: &mut dyn FnMut(NodeId, Rect, &'a Fragment, &'a TextRun)) {
            let (sx, sy) = f.node.and_then(|n| scroll.elements.get(&n).copied()).unwrap_or_default();
            for c in &f.children {
                let (x, y) = if c.fixed { (c.x, c.y) } else { (x + c.x - sx, y + c.y - sy) };
                match (&c.kind, c.node) {
                    (FragmentKind::Text(run), Some(n)) => visit(n, Rect::new(x, y, c.w, c.h), c, run),
                    _ => walk(c, x, y, scroll, visit),
                }
            }
        }
        if let Some(l) = &self.layout {
            walk(l, -self.scroll.page.0, -self.scroll.page.1, &self.scroll, visit);
        }
    }

    /// The boxes of a part of a text node, in viewport coordinates.
    pub(crate) fn text_rects(&self, n: NodeId, from: u32, to: u32) -> Vec<Rect> {
        let mut runs = Vec::new();
        match self.pieces_of(n, true) {
            Some(all) => {
                for (f, x, y) in all {
                    if let FragmentKind::Text(run) = &f.kind {
                        runs.push((Rect::new(x, y, f.w, f.h), run, f.style.text.writing_mode));
                    }
                }
            }
            None => self.text_runs(&mut |m, r, f, run| {
                if m == n {
                    runs.push((r, run, f.style.text.writing_mode));
                }
            }),
        }
        if from == to {
            // Where a caret would be.
            let after = |r: &&(Rect, &TextRun, WritingMode)| r.1.glyphs.iter().any(|g| g.at <= from);
            let at = runs.iter().rev().find(after).or(runs.first());
            let caret = |(r, g, mode): &(Rect, &TextRun, WritingMode)| {
                let at = place_in(g, run_length(r, *mode), from);
                run_piece(r, *mode, at, at)
            };
            return at.map(caret).into_iter().collect();
        }
        runs.iter().filter_map(|(r, g, mode)| part_of(r, *mode, g, from, to)).collect()
    }

    /// The boxes of the selected text, in viewport coordinates.
    pub(crate) fn selection_rects(&self, styled: bool) -> Vec<Rect> {
        let parts = self.selected_parts();
        let mut out = Vec::new();
        self.text_runs(&mut |n, r, f, g| {
            if let Some(&(from, to)) = parts.get(&n).filter(|_| !f.style.text.no_select && !f.style.is_inert() && (styled || !self.has_selection_style(n))) {
                out.extend(part_of(&r, f.style.text.writing_mode, g, from, to));
            }
        });
        out
    }

    /// Whether the page says how a text looks when it is selected.
    pub(crate) fn has_selection_style(&self, text: NodeId) -> bool {
        self.doc.flat_parent(text).is_some_and(|p| self.styles.pseudo(p, PseudoElement::Selection).is_some())
    }

    /// The texts that are selected, and from where to where.
    /// The texts that are selected, and what the selection starts and ends in.
    pub(crate) fn selected_nodes(&self) -> Vec<NodeId> {
        let Some(range) = &self.selected else { return Vec::new() };
        let ends = [range.start.get(), range.end.get()];
        if ends[0] == ends[1] { return Vec::new() }
        self.selected_parts().into_keys().chain(ends.map(|e| e.0)).collect()
    }
    fn selected_parts(&self) -> HashMap<NodeId, (u32, u32)> {
        let Some(range) = &self.selected else { return HashMap::default() };
        let is_text = |n: &NodeId| self.doc.element(*n).is_none();
        self.parts_between(range.start.get(), range.end.get()).into_iter().filter(|p| is_text(&p.0)).collect()
    }

    /// The place in a text that is closest to a point of the viewport, with
    /// `any` also in one that cannot be selected.
    pub(crate) fn text_at(&self, x: f32, y: f32, any: bool) -> Option<(NodeId, u32)> {
        let mut best = (f32::INFINITY, None);
        self.text_runs(&mut |n, r, f, g| {
            if !any && f.style.text.no_select || f.style.is_inert() || !f.style.text.visible || g.glyphs.is_empty() {
                return;
            }
            let dy = (r.y0 - y).max(y - r.y1).max(0.0);
            let dx = (r.x0 - x).max(x - r.x1).max(0.0);
            let mode = f.style.text.writing_mode;
            let d = if mode.is_vertical() { dx * 100.0 + dy } else { dy * 100.0 + dx };
            if d < best.0 {
                best = (d, Some((n, run_length(&r, mode), along_run(&r, mode, x, y), g)));
            }
        });
        let (n, long, at, run) = best.1?;
        let g = &run.glyphs;
        let len = self.doc.text_content(n).encode_utf16().count() as u32;
        // Between which two characters the point is.
        let end = |i: usize| g.get(i + 1).map_or(long, |g| g.x);
        let i = (0..g.len()).find(|&i| at < end(i)).unwrap_or(g.len() - 1);
        let next = if run.rtl { i.checked_sub(1) } else { Some(i + 1) }.and_then(|i| g.get(i));
        let next = next.map_or(g.at(i).at + 1, |g| g.at.max(1));
        let middle = (g.at(i).x + end(i)) / 2.0;
        Some((n, if (at < middle) != run.rtl { g.at(i).at } else { next }.min(len)))
    }

    /// The bounding box of every element that has one, in page coordinates and
    /// with transforms applied.
    pub fn element_rects(&self) -> HashMap<NodeId, Rect> {
        self.rects_with(u128::MAX)
    }
    /// The bounding box of an element. The first few who ask don't have all
    /// others found.
    pub(crate) fn rect_of(&self, n: NodeId) -> Option<Rect> {
        let asked = self.rect_asks.get();
        if self.rects.borrow().is_some() || asked > 8 || !self.stands_alone(n) {
            self.rect_asks.set(0);
            return self.rects().get(&n).copied();
        }
        self.rect_asks.set(asked + 1);
        self.rects_with(rustium_layout::bit_of(n)).get(&n).copied()
    }
    /// Whether no blocks inside an element change its bounding box.
    fn stands_alone(&self, n: NodeId) -> bool {
        let is_inline = |s: &rustium_css::ComputedStyle| s.display.is_inline_box() || s.display == Display::Contents;
        let mut all: Vec<NodeId> = vec![n];
        let mut at = 0;
        while let Some(&k) = all.get(at) {
            at += 1;
            match self.styles.get(k) {
                Some(s) if is_inline(s) => all.extend_from_slice(&self.doc.flat_children(k)),
                Some(s) if k != n && !s.display.is_inline_level() && !s.is_floating() && !s.is_out_of_flow() => return false,
                _ => {}
            }
            if all.len() > 50 {
                return false;
            }
        }
        true
    }
    /// The bounding boxes of all elements, or if not all bits are wanted of
    /// some that have one of them, but then without what blocks in inline
    /// elements do.
    fn rects_with(&self, bits: u128) -> HashMap<NodeId, Rect> {
        fn union(a: Rect, b: Rect) -> Rect {
            Rect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) }
        }
        struct Found {
            rect: Rect,
            /// Only an empty inline box, which counts for nothing beside others.
            empty: bool,
            /// Left and right edges of the content box.
            content: (f32, f32),
        }
        type Boxes = HashMap<NodeId, Found>;
        type Page<'a> = (&'a Document, &'a rustium_css::StyleTree);
        fn visit(
            page: Page,
            children: &[Fragment],
            (x, y): (f32, f32),
            m: &Space,
            fixed: (f32, f32),
            scroll: &HashMap<NodeId, (f32, f32)>,
            out: &mut Boxes,
            bits: u128,
        ) {
            for c in children {
                if bits != u128::MAX && c.node.map_or(0, rustium_layout::bit_of) & bits == 0 && !c.children.may_have(bits) && !c.foreign.may_have(bits) {
                    continue;
                }
                let (x, y) = if c.fixed { (fixed.0 + c.x, fixed.1 + c.y) } else { (x + c.x, y + c.y) };
                let is_box = !matches!(c.kind, FragmentKind::Text(_) | FragmentKind::Shape(_));
                let r = Rect::new(x, y, c.w, c.h);
                let moved = is_box && c.style.is_transformed() && !matches!(c.kind, FragmentKind::Inline { .. });
                let inner = if moved { m.then(rustium_paint::box_space(c, r)) } else { *m };
                if let Some(n) = c.node.filter(|_| is_box) {
                    let (rect, empty) = (inner.projection().bounds(&r), c.is_empty_inline());
                    let side = |i: usize| c.style.border(i) + c.padding[i];
                    let content = (rect.x0 + side(3), rect.x1 - side(1));
                    match out.get_mut(&n) {
                        Some(o) if !o.empty && empty => {}
                        Some(o) if !o.empty => o.rect = union(o.rect, rect),
                        _ => drop(out.insert(n, Found { rect, empty, content })),
                    }
                }
                let scrolled = c.node.filter(|_| is_box).and_then(|n| scroll.get(&n)).copied().unwrap_or_default();
                let below = if is_box && inner != Space::IDENTITY || !c.style.raw.is_empty() { space_below(&c.style, &r, inner) } else { inner };
                if bits == u128::MAX || c.children.may_have(bits) {
                    visit(page, &c.children, (x - scrolled.0, y - scrolled.1), &below, fixed, scroll, out, bits);
                }
                if let (true, Some(n)) = (c.foreign.may_have(bits), c.node) {
                    let edge = |i: usize| c.style.border(i) + c.padding[i];
                    let content = Rect { x0: x + edge(3), y0: y + edge(0), x1: x + c.w - edge(1), y1: y + c.h - edge(2) };
                    let spaces: HashMap<_, _> = rustium_paint::foreign_spaces(page.0, page.1, n, &content).into_iter().collect();
                    for k in &c.foreign {
                        if let Some(m) = k.node.and_then(|n| spaces.get(&n)) {
                            let m = below.then(Space::from(*m));
                            visit(page, std::slice::from_ref(k), (0.0, 0.0), &m, fixed, scroll, out, bits);
                        }
                    }
                }
            }
        }
        let mut found = HashMap::default();
        if let Some(l) = &self.layout {
            visit((&self.doc, self.zoomed.as_ref().unwrap_or(&self.styles)), &l.children, (0.0, 0.0), &Space::IDENTITY, self.scroll.page, &self.scroll.elements, &mut found, bits);
        }
        if bits != u128::MAX {
            return found.into_iter().map(|(n, f)| (n, f.rect)).collect();
        }
        // Blocks inside an inline element belong to its area, along with the
        // rest of the line they interrupt.
        let is_inline = |n: NodeId| {
            self.styles.get(n).is_some_and(|s| s.display.is_inline_box() || s.display == Display::Contents)
        };
        let boxless = |n: NodeId| self.styles.get(n).is_some_and(|s| s.display == Display::Contents);
        let is_block = |s: &rustium_css::ComputedStyle| s.display != Display::Contents && !s.display.is_inline_level() && !s.is_floating() && !s.is_out_of_flow();
        // Those with blocks somewhere in them, the innermost first.
        let mut order: Vec<(usize, NodeId)> = Vec::new();
        let mut seen = rustium_dom::quick::HashSet::default();
        for (k, _) in self.styles.elements().filter(|(_, s)| is_block(s)) {
            let mut up = self.doc.flat_parent(k);
            while let Some(n) = up.filter(|&n| is_inline(n) && seen.insert(n)) {
                order.push((self.ancestors(Some(n)).len(), n));
                up = self.doc.flat_parent(n);
            }
        }
        order.sort_unstable_by_key(|o| std::cmp::Reverse(o.0));
        // What is in elements without a box, for what is around them.
        let mut through: HashMap<NodeId, Rect> = HashMap::default();
        let mut wide = rustium_dom::quick::HashSet::default();
        for (_, n) in order {
            let mut area = found.get(&n).map(|f| f.rect);
            let mut blocks = false;
            for &k in self.doc.flat_children(n).iter() {
                let Some(s) = self.styles.get(k) else { continue };
                if !is_block(s) && !wide.contains(&k) {
                    continue;
                }
                if let Some(r) = through.get(&k).copied().or_else(|| found.get(&k).map(|f| f.rect)) {
                    blocks = true;
                    area = Some(area.map_or(r, |a| union(a, r)));
                }
            }
            let Some(mut rect) = area.filter(|_| blocks) else { continue };
            wide.insert(n);
            if boxless(n) {
                through.insert(n, rect);
                continue;
            }
            let container = self.ancestors(self.doc.flat_parent(n)).into_iter().find(|&a| !is_inline(a));
            if let Some(c) = container.and_then(|c| found.get(&c)) {
                (rect.x0, rect.x1) = c.content;
            }
            let content = (rect.x0, rect.x1);
            found.insert(n, Found { rect, empty: false, content });
        }
        found.into_iter().map(|(n, f)| (n, f.rect)).collect()
    }

    /// One line per element with a box: a selector path, then the left, top,
    /// width and height of its bounding box.
    pub fn dump_layout(&self) -> String {
        let rects = self.element_rects();
        let mut out = String::new();
        for n in self.doc.descendants(self.doc.page) {
            let Some(r) = rects.get(&n) else { continue };
            let mut path = Vec::new();
            for a in self.ancestors(Some(n)) {
                let (Some(e), Some(p)) = (self.doc.element(a), self.doc.parent(a)) else { continue };
                let index = self.doc.children(p).iter().filter(|&&c| self.doc.element(c).is_some()).take_while(|&&c| c != a).count();
                path.push(format!("{}:{}", e.name, index + 1));
            }
            path.reverse();
            out += &format!("{}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\n", path.join(">"), r.x0, r.y0, r.w(), r.h());
        }
        out
    }

    /// Where a caret goes in a field for each offset of its value, in page
    /// coordinates.
    pub(crate) fn caret_places(&self, n: NodeId) -> Vec<Rect> {
        let found = self.fragment_of(n);
        let Some((f, x, y)) = found else { return Vec::new() };
        fn runs(f: &Fragment, x: f32, y: f32, out: &mut Vec<(Rect, Vec<f32>)>) {
            if let FragmentKind::Text(run) = &f.kind {
                out.push((Rect::new(x, y, f.w, f.h), run.glyphs.iter().map(|g| g.x).collect()));
            }
            f.children.iter().for_each(|c| runs(c, x + c.x, y + c.y, out));
        }
        let style = &f.style;
        let area = self.doc.is_html(n, "textarea");
        let size = style.text.font_size * 1.2;
        let left = x + style.border(3) + f.padding[3];
        let top = if area { y + style.border(0) + f.padding[0] } else { y + (f.h - size) / 2.0 };
        let v: Vec<char> = forms::value(&self.doc, n).chars().collect();
        let mut all = Vec::new();
        // An empty field shows its placeholder.
        if !v.is_empty() {
            let (sx, sy) = self.scroll.elements.get(&n).copied().unwrap_or_default();
            runs(f, x - sx, y - sy, &mut all);
        }
        let mut out = Vec::new();
        let mut at = Rect::new(left, all.first().map_or(top, |r| r.0.y0), 1.0, all.first().map_or(size, |r| r.0.h()));
        let mut all = all.into_iter().peekable();
        let mut used = 0;
        for i in 0..=v.len() {
            // Lines without text have no run.
            while all.peek().is_some_and(|r| used >= r.1.len()) {
                all.next();
                used = 0;
            }
            let newline = v.get(i) == Some(&'\n');
            let glyph = all.peek().filter(|_| i < v.len() && !newline).map(|(r, g)| Rect::new(r.x0 + g[used], r.y0, 1.0, r.h()));
            let place = glyph.unwrap_or(at);
            for _ in 0..v.get(i).map_or(1, |c| c.len_utf16()) {
                out.push(place);
            }
            if newline {
                at = Rect::new(left, at.y0 + at.h(), 1.0, at.h());
            } else if let Some((r, g)) = all.peek() {
                used += 1;
                at = Rect::new(g.get(used).map_or(r.x1, |x| r.x0 + x), r.y0, 1.0, r.h());
            }
        }
        out
    }

    /// The caret or selection of the focused field, in viewport coordinates.
    pub(crate) fn caret(&self) -> Vec<Rect> {
        let Some(n) = self.focused.filter(|&n| forms::is_text_field(&self.doc, n)) else { return Vec::new() };
        let Some(r) = self.element_rect(n) else { return Vec::new() };
        let places = self.caret_places(n);
        let (s, e, _) = self.doc.element(n).map_or((0, 0, 0), |e| e.state.selection);
        let last = places.len().saturating_sub(1);
        let (s, e) = ((s as usize).min(last), (e as usize).min(last));
        let (sx, sy) = self.scroll.page;
        let clip = |p: Rect| {
            let x = |v: f32| v.clamp(r.x0 + 1.0, (r.x1 - 2.0).max(r.x0 + 1.0)) - sx;
            Rect { x0: x(p.x0), y0: p.y0.max(r.y0) - sy, x1: x(p.x1), y1: p.y1.min(r.y1) - sy }
        };
        if s >= e {
            let Some(p) = places.get(s) else { return Vec::new() };
            let mut p = clip(*p);
            p.x1 = p.x0 + 1.0;
            return vec![p];
        }
        let pairs = places[s..=e].windows(2).filter(|w| w[0].y0 == w[1].y0);
        pairs.map(|w| clip(Rect { x1: w[1].x0, ..w[0] })).collect()
    }

    /// The address of the page's icon.
    pub fn icon_url(&self) -> Option<Url> {
        let link = self.doc.descendants(self.doc.page).find(|&n| {
            self.doc.is_html(n, "link")
                && self.doc.attr(n, "href").is_some()
                && self.doc.attr(n, "rel").is_some_and(|r| r.to_ascii_lowercase().split_ascii_whitespace().any(|r| r == "icon"))
        });
        match link {
            Some(n) => self.base.join(self.doc.attr(n, "href")?).ok(),
            None if matches!(self.url.scheme.as_str(), "http" | "https") => self.url.join("/favicon.ico").ok(),
            None => None,
        }
    }
}

/// Where the first fragments of elements are in the tree of fragments.
#[derive(Default)]
pub(crate) struct Places {
    /// For each fragment its parent, and which child it is there.
    up: Vec<(u32, u32)>,
    first: HashMap<NodeId, u32>,
    /// All fragments of each node, once many have asked.
    pieces: HashMap<NodeId, Vec<u32>>,
    /// How often somebody has asked. The first few have a look themselves.
    asked: u32,
}

impl Places {
    fn is_early(&mut self) -> bool {
        self.asked += 1;
        self.asked < 9
    }
    fn add(&mut self, f: &Fragment, parent: u32, i: u32) {
        let me = self.up.len() as u32;
        self.up.push((parent, i));
        if let Some(n) = f.node.filter(|_| !matches!(f.kind, FragmentKind::Text(_))) {
            self.first.entry(n).or_insert(me);
        }
        for (i, c) in f.children.iter().enumerate() {
            self.add(c, me, i as u32);
        }
    }
    /// Notes which fragments are of which node, in the order of [`Self::add`].
    fn add_pieces(&mut self, f: &Fragment, next: &mut u32) {
        let me = *next;
        *next += 1;
        for n in f.node.into_iter().chain(f.split.filter(|&s| f.node != Some(s))) {
            self.pieces.entry(n).or_default().push(me);
        }
        for c in &f.children {
            self.add_pieces(c, next);
        }
    }
}

impl Core {
    /// The fragments of a node, with their places in the viewport. Fixed boxes
    /// stay where they are if `fixed` says so.
    pub(crate) fn pieces_of(&self, n: NodeId, fixed: bool) -> Option<Vec<(&Fragment, f32, f32)>> {
        let root = self.layout.as_ref()?;
        let mut all = self.places.borrow_mut();
        if all.pieces.is_empty() && all.is_early() {
            type At = (f32, f32);
            fn find<'a>(f: &'a Fragment, (x, y): At, n: NodeId, fixed: bool, scroll: &HashMap<NodeId, At>, out: &mut Vec<(&'a Fragment, f32, f32)>) {
                if f.node == Some(n) || f.split == Some(n) {
                    out.push((f, x, y));
                }
                if !f.children.may_have(rustium_layout::bit_of(n)) {
                    return;
                }
                let (sx, sy) = f.node.and_then(|n| scroll.get(&n).copied()).unwrap_or_default();
                for c in &f.children {
                    find(c, if fixed && c.fixed { (c.x, c.y) } else { (x + c.x - sx, y + c.y - sy) }, n, fixed, scroll, out);
                }
            }
            let mut out = Vec::new();
            find(root, (-self.scroll.page.0, -self.scroll.page.1), n, fixed, &self.scroll.elements, &mut out);
            return Some(out);
        }
        if all.up.is_empty() {
            all.add(root, 0, 0);
        }
        if all.pieces.is_empty() {
            all.add_pieces(root, &mut 0);
        }
        let mut out = Vec::new();
        for &at in all.pieces.get(&n).into_iter().flatten() {
            let (mut at, mut path) = (at, Vec::new());
            while at != 0 {
                let (up, i) = all.up[at as usize];
                path.push(i as usize);
                at = up;
            }
            let (mut f, mut x, mut y) = (root, -self.scroll.page.0, -self.scroll.page.1);
            for i in path.into_iter().rev() {
                let (sx, sy) = f.node.and_then(|n| self.scroll.elements.get(&n).copied()).unwrap_or_default();
                f = f.children.get(i)?;
                (x, y) = if fixed && f.fixed { (f.x, f.y) } else { (x + f.x - sx, y + f.y - sy) };
            }
            out.push((f, x, y));
        }
        Some(out)
    }
    /// The first fragment of an element, with its page position.
    pub(crate) fn fragment_of(&self, n: NodeId) -> Option<(&Fragment, f32, f32)> {
        let root = self.layout.as_ref()?;
        let mut all = self.places.borrow_mut();
        if all.up.is_empty() && all.is_early() {
            fn find(f: &Fragment, (x, y): (f32, f32), n: NodeId) -> Option<(&Fragment, f32, f32)> {
                if f.node == Some(n) && !matches!(f.kind, FragmentKind::Text(_)) {
                    return Some((f, x, y));
                }
                if !f.children.may_have(rustium_layout::bit_of(n)) {
                    return None;
                }
                f.children.iter().find_map(|c| find(c, (x + c.x, y + c.y), n))
            }
            return find(root, (root.x, root.y), n);
        }
        if all.up.is_empty() {
            all.add(root, 0, 0);
        }
        let mut at = *all.first.get(&n)?;
        let mut path = Vec::new();
        while at != 0 {
            let (up, i) = all.up[at as usize];
            path.push(i as usize);
            at = up;
        }
        let (mut f, mut x, mut y) = (root, root.x, root.y);
        for i in path.into_iter().rev() {
            f = f.children.get(i)?;
            (x, y) = (x + f.x, y + f.y);
        }
        (f.node == Some(n)).then_some((f, x, y))
    }
}

/// Shows what is wrong with an XML document at its start.
fn add_parse_error(doc: &mut Document, error: &str) {
    let ns = rustium_dom::Namespace::Html;
    let e = doc.create_element(ns, "parsererror", vec![rustium_dom::Attribute::new(
        "style",
        "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black",
    )]);
    let parts = [
        ("h3", "", "This page contains the following errors:"),
        ("div", "font-family:monospace;font-size:12px", error),
        ("h3", "", "Below is a rendering of the page up to the first error."),
    ];
    for (name, style, text) in parts {
        let attrs = if style.is_empty() { Vec::new() } else { vec![rustium_dom::Attribute::new("style", style)] };
        let part = doc.create_element(ns, name, attrs);
        let t = doc.create(rustium_dom::NodeData::Text(text.into()));
        doc.append(part, t);
        doc.append(e, part);
    }
    match doc.document_element() {
        Some(root) => {
            let body = doc.children(root).iter().copied().find(|&n| doc.is_html(n, "body"));
            let at = body.unwrap_or(root);
            let first = doc.children(at).first().copied();
            doc.insert(at, e, first);
        }
        None => {
            let root = doc.create_element(ns, "html", Vec::new());
            let body = doc.create_element(ns, "body", Vec::new());
            doc.append(body, e);
            doc.append(root, body);
            doc.append(Document::ROOT, root);
        }
    }
}

/// The base URL that a document asks for, or its own address.
pub(crate) fn base_url(doc: &Document, url: &Url, own: &Url) -> Url {
    doc.descendants(doc.page)
        .find(|&n| doc.is_html(n, "base") && doc.attr(n, "href").is_some())
        .and_then(|n| url.join(doc.attr(n, "href")?).ok())
        .filter(|u| !matches!(u.scheme.as_str(), "data" | "javascript"))
        .unwrap_or_else(|| if own.scheme == "about" { url.clone() } else { own.clone() })
}

/// The image that an `<object>` or `<embed>` element refers to, if its type or
/// name says that it is one.
pub(crate) fn held_image(e: &rustium_dom::Element, vectors: bool) -> Option<images::Source> {
    let url = e.attr(if e.name == "object" { "data" } else { "src" })?.trim();
    let kind = e.attr("type").map(|t| t.trim().to_ascii_lowercase()).unwrap_or_default();
    let named = || {
        let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
        url.starts_with("data:image/") || [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".avif", ".bmp"].iter().any(|x| path.ends_with(x))
    };
    let is = if kind.is_empty() { named() } else { kind.starts_with("image/") };
    let vector = kind == "image/svg+xml" || kind.is_empty() && (url.starts_with("data:image/svg") || url.split(['?', '#']).next().is_some_and(|u| u.to_ascii_lowercase().ends_with(".svg")));
    (is && !url.is_empty() && (vectors || !vector)).then(|| images::Source { url: url.to_string(), density: 1.0 })
}

thread_local! {
    /// Whether to lay out everything a second time, to find mistakes in what
    /// is used again.
    static CHECKS: bool = std::env::var_os("RUSTIUM_LAYOUT").is_some_and(|v| v == "check");
}
