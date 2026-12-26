//! What is in the browser window. Its own controls are HTML, rendered by the
//! same engine as web pages; clicks are recognised by element id. The pages
//! are elsewhere (see `view`): each site has a process of its own.

use crate::view::{bitmap, changed, clip, Keys, Order, Place, Room, Say, Trip};
use crate::window::{Bell, Button, Event, Look, Pressed};
use crate::{parse_location, Options};
use rustium_css::Viewport;
use rustium_engine::fetcher::Fetcher;
use rustium_engine::{desk, Env, Page, Shared};
use rustium_gate::Gate;
use rustium_net::{site, At, CacheMode, Request, Response};
use rustium_paint::{Bitmap, Canvas};
use rustium_url::Url;
use std::any::Any;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Height of the tab strip and toolbar in CSS pixels.
const CHROME_HEIGHT: f32 = 78.0;
/// How many processes without a tab are kept, as the user may come back.
const KEPT: usize = 4;

struct Entry {
    url: Url,
    scroll: (f32, f32),
    /// The step in the history of the page itself.
    state: u32,
    /// The load that the entry was made for, once its document is there.
    document: Option<u64>,
}

impl Entry {
    fn new(url: Url) -> Entry {
        Entry { url, scroll: (0.0, 0.0), state: 0, document: None }
    }
}

struct Tab {
    id: u64,
    history: Vec<Entry>,
    index: usize,
    /// Which process has the page that is shown, and which load it is of.
    host: Option<u64>,
    load: u64,
    /// The same for the one that is loading.
    coming: Option<(u64, Trip)>,
    /// What the page says of itself.
    title: String,
    url: Option<Url>,
    scroll: (f32, f32),
    icon: Option<Bitmap>,
    /// What it looks like.
    picture: Canvas,
    /// The tab whose page has opened this one as a window, and its number
    /// there. That page also has what is shown here.
    popup: Option<(u64, u32)>,
}

impl Tab {
    fn new(id: u64) -> Tab {
        Tab { id, history: Vec::new(), index: 0, host: None, load: 0, coming: None, title: String::new(), url: None, scroll: (0.0, 0.0), icon: None, picture: Canvas::new(0, 0), popup: None }
    }
    fn url(&self) -> Option<&Url> {
        self.history.get(self.index).map(|e| &e.url)
    }
    fn title(&self) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        self.url().filter(|u| u.scheme != "about").map_or_else(|| "New Tab".into(), |u| u.to_string())
    }
    fn is_loading(&self) -> bool {
        self.coming.is_some()
    }
}

/// Text being edited in the address bar.
struct Edit {
    text: Vec<char>,
    caret: usize,
    all_selected: bool,
}

/// The side that has the pages of a site.
pub struct Side {
    pub gate: Arc<Gate>,
    /// Lets it read files.
    pub open: Box<dyn Fn() + Send>,
    /// Lets it find what its site has stored.
    pub keep: Box<dyn Fn(&str) + Send>,
    /// It ends when this is dropped.
    #[allow(dead_code)]
    pub kept: Box<dyn Any + Send>,
}
/// Starts such a side, which says things and at last nothing.
pub type Starter = Box<dyn Fn(Box<dyn Fn(Option<Say>) + Send + Sync>) -> Result<Side, String> + Send>;

struct Host {
    id: u64,
    /// Empty until there is one.
    site: String,
    side: Side,
    /// Where it listens, and what it has to hear once it does.
    ear: Option<u32>,
    early: Vec<Order>,
    /// It has not shown anything yet.
    fresh: bool,
    /// When it was needed last, by a count.
    used: u64,
}
impl Host {
    fn send(&mut self, o: Order) {
        match self.ear {
            Some(e) => self.side.gate.news(e, &o),
            None => self.early.push(o),
        }
    }
}

struct App {
    env: Env,
    /// Leads to the window.
    bell: Bell,
    look: Look,
    /// What the window shows, or will soon.
    shown: Canvas,
    title: String,
    cursor: String,
    /// Something has to be drawn, and the last picture is still on its way.
    dirty: bool,
    waiting: bool,
    over: bool,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    chrome: Option<Page>,
    chrome_html: String,
    edit: Option<Edit>,
    status: Option<String>,
    mouse: (f32, f32),
    keys: Keys,
    zoom: f32,
    /// Whether the pointer was over the page.
    over_page: bool,
    /// The tab that has the whole screen.
    fullscreen: Option<u64>,
    starter: Starter,
    /// All pages are in one place.
    single: bool,
    hosts: Vec<Host>,
    /// What the hosts know of the window, and who shows what in it.
    room: Room,
    watched: Option<(u64, Place)>,
    /// Whose pictures wait to be shown.
    owed: Vec<u64>,
    news: Arc<Mutex<Sender<Input>>>,
}

/// What wakes the browser up.
pub enum Input {
    Say(u64, Say),
    Ended(u64),
    Event(Event),
}

/// Begins to run the browser in a window. Gives what hears about the window.
pub fn start(options: Options, bell: Bell, starter: Starter, single: bool) -> Result<impl Fn(Event) + 'static, String> {
    let (tx, rx) = channel::<Input>();
    let news = Arc::new(Mutex::new(tx.clone()));
    let first = start_host(&starter, &news, 1)?;
    let end = bell.clone();
    let work = move || {
        let work = move || run(options, bell, starter, single, first, news, rx);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        end.end();
    };
    std::thread::Builder::new().name("browser".into()).stack_size(64 << 20).spawn(work).map_err(|e| e.to_string())?;
    Ok(move |e| drop(tx.send(Input::Event(e))))
}
fn start_host(starter: &Starter, news: &Arc<Mutex<Sender<Input>>>, id: u64) -> Result<Host, String> {
    let news = news.clone();
    let side = starter(Box::new(move |s| {
        let i = s.map_or(Input::Ended(id), |s| Input::Say(id, s));
        let _ = news.lock().unwrap_or_else(|e| e.into_inner()).send(i);
    }))?;
    Ok(Host { id, site: String::new(), side, ear: None, early: Vec::new(), fresh: true, used: 0 })
}

fn run(mut options: Options, bell: Bell, starter: Starter, single: bool, first: Host, news: Arc<Mutex<Sender<Input>>>, rx: Receiver<Input>) {
    let urls = std::mem::take(&mut options.urls);
    let mut app = App {
        // The controls load nothing.
        env: Shared::new(Fetcher::new(|_| {})),
        bell,
        look: Look::default(),
        shown: Canvas::new(0, 0),
        title: String::new(),
        cursor: String::new(),
        dirty: true,
        waiting: false,
        over: false,
        tabs: Vec::new(),
        active: 0,
        next_id: 1,
        chrome: None,
        chrome_html: String::new(),
        edit: None,
        status: None,
        mouse: (0.0, 0.0),
        keys: [false; 4],
        zoom: 1.0,
        over_page: false,
        fullscreen: None,
        starter,
        single,
        hosts: vec![first],
        room: Room::default(),
        watched: None,
        owed: Vec::new(),
        news,
    };
    // Pages want to know how large they are.
    while app.look.size.0 == 0 {
        match rx.recv() {
            Ok(i) => app.input(i),
            Err(_) => return,
        }
        if app.over {
            return;
        }
    }
    if urls.is_empty() {
        app.open_tab(None, true);
    }
    for (i, u) in urls.into_iter().enumerate() {
        app.open_tab(Some(u), i == 0);
    }
    while !app.over && !app.tabs.is_empty() {
        app.settle();
        if app.dirty && !app.waiting && !app.look.minimized {
            app.dirty = false;
            app.draw();
            if !app.waiting {
                app.pay();
            }
        }
        let Ok(mut i) = rx.recv() else { return };
        loop {
            app.input(i);
            if app.over || app.tabs.is_empty() {
                return;
            }
            match rx.try_recv() {
                Ok(n) => i = n,
                Err(_) => break,
            }
        }
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

const CHROME_CSS: &str = "
*{box-sizing:border-box} body{margin:0;font:13px 'Segoe UI',system-ui;color:#3c4043;background:#dee1e6;overflow:hidden;cursor:default}
.tabs{display:flex;height:38px;padding:6px 8px 0;align-items:flex-end}
.tab{display:flex;align-items:center;gap:8px;height:32px;flex:0 1 232px;min-width:44px;padding:0 8px 0 12px;border-radius:8px 8px 0 0}
.tab:hover{background:#eceef1}.tab.on{background:#fff}
.tab img,.tab .dot{width:16px;height:16px;flex:none}.dot{border-radius:50%;border:2px solid #9aa0a6}.dot.busy{border-color:#1a73e8}
.name{flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.x{width:18px;height:18px;border-radius:50%;flex:none;padding:5px}.x:hover,.btn:hover{background:#dadce0}
.btn{width:30px;height:30px;border-radius:50%;flex:none;padding:7px;color:#5f6368}.btn.off{color:#bdc1c6;background:none}
#newtab{width:26px;height:26px;padding:7px;margin:0 0 3px 4px}
.bar{display:flex;align-items:center;gap:4px;height:40px;padding:0 10px;background:#fff;border-bottom:1px solid #dadce0}
#omni{flex:1;min-width:0;height:28px;margin-left:4px;padding:0 14px;border-radius:14px;background:#f1f3f4;font-size:14px;line-height:28px;
white-space:pre;overflow:hidden;cursor:text;color:#202124}
#omni.edit{background:#fff;box-shadow:0 0 0 2px #1a73e8}#omni i{color:#80868b;font-style:normal}
.sel{background:#b4d7ff}.caret{display:inline-block;width:1px;height:17px;background:#000;vertical-align:-3px;margin-right:-1px}
svg{display:block;width:100%;height:100%;fill:none;stroke:currentColor;stroke-width:2;stroke-linecap:round;stroke-linejoin:round}
@media (prefers-color-scheme:dark){body{background:#202124;color:#e8eaed}.tab.on,.bar{background:#35363a}.tab:hover{background:#292a2d}
.tab.on:hover{background:#35363a}.bar{border-color:#4a4b50}#omni{background:#202124;color:#e8eaed}#omni.edit{background:#202124}
.btn{color:#e8eaed}.btn.off{color:#6b6e73}.x:hover,.btn:hover{background:#5f6368}.btn.off:hover{background:none}.sel{background:#2a5db0}.caret{background:#fff}}
";

const CRASHED: &str = "<!doctype html><title>Crashed</title><style>body{font:16px 'Segoe UI',system-ui;color:#5f6368;margin:20vh auto;max-width:32em;padding:0 1em}
h1{color:#202124;font-size:24px;font-weight:500}@media (prefers-color-scheme:dark){html{background:#202124}body{color:#9aa0a6}h1{color:#e8eaed}}</style>
<h1>This page has stopped working</h1><p>Something went wrong while it was shown. Other sites are not affected. Reload to try again.";

const BACK: &str = "<svg viewBox='0 0 16 16'><path d='M14 8H2M8 2 2 8l6 6'/></svg>";
const FORWARD: &str = "<svg viewBox='0 0 16 16'><path d='M2 8h12M8 2l6 6-6 6'/></svg>";
const RELOAD: &str = "<svg viewBox='0 0 16 16'><path d='M13.7 8a5.7 5.7 0 1 1-1.7-4l2 2M14 2v4h-4'/></svg>";
const CROSS: &str = "<svg viewBox='0 0 16 16'><path d='M2 2l12 12M14 2 2 14'/></svg>";
const PLUS: &str = "<svg viewBox='0 0 16 16'><path d='M8 1v14M1 8h14'/></svg>";

impl App {
    fn scale(&self) -> f32 {
        self.look.scale.max(0.1)
    }

    fn dark(&self) -> bool {
        self.look.dark
    }

    /// Window size in CSS pixels at normal zoom.
    fn window_size(&self) -> (f32, f32) {
        let (w, h) = self.look.size;
        (w as f32 / self.scale(), h as f32 / self.scale())
    }

    /// How much of the window is for the browser's own controls.
    fn bar(&self) -> f32 {
        if self.fullscreen.is_some() { 0.0 } else { CHROME_HEIGHT }
    }
    fn bar_pixels(&self) -> u32 {
        (self.bar() * self.scale()).round() as u32
    }
    /// Gives a tab the whole screen, or ends that.
    fn set_fullscreen(&mut self, tab: Option<u64>) {
        if self.fullscreen == tab {
            return;
        }
        self.fullscreen = tab;
        self.bell.fullscreen(tab.is_some());
        self.redraw();
    }

    fn redraw(&mut self) {
        self.dirty = true;
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // ---- where pages are ----------------------------------------------

    fn host(&mut self, id: u64) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|h| h.id == id)
    }
    fn tab(&mut self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    /// Starts another process. `None` if that did not work, which the user
    /// gets to know.
    fn new_host(&mut self) -> Option<u64> {
        let id = self.new_id();
        match start_host(&self.starter, &self.news, id) {
            Ok(mut h) => {
                h.send(Order::Room(self.room));
                self.hosts.push(h);
                Some(id)
            }
            Err(e) => {
                self.status = Some(e);
                self.redraw();
                None
            }
        }
    }
    /// The process that has the pages of a site, for a page that tab `i` will
    /// show.
    fn choose(&mut self, i: usize, url: &Url) -> Option<u64> {
        if self.single {
            return self.hosts.first().map(|h| h.id);
        }
        // Nothing else may ever be with what is of no site.
        let name = if url.scheme == "data" { "data:".to_string() } else { site(url) };
        let known = match name.as_str() {
            "" => self.tabs[i].host.filter(|h| self.hosts.iter().any(|o| o.id == *h)),
            "data:" => None,
            _ => self.hosts.iter().find(|h| h.site == name).map(|h| h.id),
        };
        let id = match known.or_else(|| self.hosts.iter().find(|h| h.site.is_empty()).map(|h| h.id)) {
            Some(id) => id,
            None => self.new_host()?,
        };
        if !name.is_empty() {
            self.assign(id, name);
        }
        Some(id)
    }
    fn assign(&mut self, id: u64, name: String) {
        if let Some(h) = self.host(id).filter(|h| h.site != name) {
            if name == "file:" {
                (h.side.open)();
            }
            (h.side.keep)(&name);
            h.site = name.clone();
            h.send(Order::Site(name));
        }
    }
    /// Where something is that tab `i` shows.
    fn place(&self, i: usize) -> Option<(u64, Place)> {
        let t = self.tabs.get(i)?;
        match t.popup {
            None => Some((t.host?, Place { tab: t.id, window: None })),
            Some((owner, w)) => {
                let host = self.tabs.iter().find(|t| t.id == owner)?.host?;
                Some((host, Place { tab: owner, window: Some(w) }))
            }
        }
    }
    /// Says something to the page that the user sees.
    fn send(&mut self, o: Order) {
        if let Some((h, _)) = self.watched {
            if let Some(h) = self.host(h) {
                h.send(o);
            }
        }
    }
    /// Tells the processes what has changed for them, ends those that are not
    /// needed, and has one ready for what comes next.
    fn settle(&mut self) {
        let (w, h) = self.look.size;
        let room = Room { size: (w, h.saturating_sub(self.bar_pixels()).max(1)), scale: self.scale() * self.zoom, zoom: self.zoom, look: self.look };
        if room != self.room {
            self.room = room;
            self.hosts.iter_mut().for_each(|h| h.send(Order::Room(room)));
        }
        let now = self.place(self.active);
        if now != self.watched {
            if let Some((h, _)) = self.watched.filter(|w| now.is_none_or(|n| n.0 != w.0)) {
                if let Some(h) = self.host(h) {
                    h.send(Order::Show(None));
                }
            }
            self.watched = now;
            if let Some((h, p)) = now {
                if let Some(h) = self.host(h) {
                    h.send(Order::Show(Some(p)));
                }
            }
        }
        let count = self.next_id;
        let used: Vec<u64> = self.tabs.iter().flat_map(|t| t.host.into_iter().chain(t.coming.as_ref().map(|c| c.0))).collect();
        for h in self.hosts.iter_mut().filter(|h| used.contains(&h.id)) {
            h.used = count;
        }
        let mut idle: Vec<(u64, u64)> = self.hosts.iter().filter(|h| !used.contains(&h.id) && !h.site.is_empty()).map(|h| (h.used, h.id)).collect();
        idle.sort_unstable();
        let old = idle.len().saturating_sub(KEPT);
        self.hosts.retain(|h| !idle[..old].iter().any(|o| o.1 == h.id));
        let busy = self.tabs.iter().any(|t| t.is_loading());
        if !self.single && !busy && !self.hosts.iter().any(|h| h.site.is_empty()) {
            self.new_host();
        }
    }
    /// The last pictures are on the screen, so that the next may come.
    fn pay(&mut self) {
        for h in std::mem::take(&mut self.owed) {
            if let Some(h) = self.host(h) {
                h.send(Order::Drawn());
            }
        }
    }

    // ---- tabs and navigation ------------------------------------------

    /// Asks something of a window that a page has opened. Returns whether the
    /// tab is one.
    fn ask_popup(&mut self, i: usize, order: impl FnOnce(Place) -> Order) -> bool {
        let is = self.tabs[i].popup.is_some();
        if let Some((h, p)) = self.place(i).filter(|_| is) {
            if let Some(h) = self.host(h) {
                h.send(order(p));
            }
        }
        is
    }
    /// Gives tabs whose window belongs to a page that is gone one of their own.
    fn release_popups(&mut self, owner: u64) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].popup.is_some_and(|p| p.0 == owner) {
                self.tabs[i].popup = None;
                if let Some(url) = self.tabs[i].url().cloned() {
                    self.load(i, url, Request::default());
                }
            }
        }
    }

    fn open_popup(&mut self, i: usize, window: u32) {
        let id = self.new_id();
        let mut tab = Tab::new(id);
        tab.history.push(Entry::new(Url::parse("about:blank").expect("a valid URL")));
        tab.popup = Some((self.tabs[i].id, window));
        self.tabs.insert(i + 1, tab);
        if self.active >= i {
            self.active = i + 1;
            self.edit = None;
        }
    }

    fn open_tab(&mut self, url: Option<Url>, activate: bool) {
        let id = self.new_id();
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, Tab::new(id));
        if activate {
            self.active = at;
            self.edit = None;
        }
        match url {
            Some(u) => self.navigate(at, u, Request::default(), false),
            None => {
                self.navigate(at, Url::parse("about:blank").expect("a valid URL"), Request::default(), false);
                self.start_editing();
            }
        }
    }

    fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        self.ask_popup(i, Order::Close);
        self.stop(i);
        let gone = self.tabs.remove(i);
        if let Some(h) = gone.host.and_then(|h| self.host(h)) {
            h.send(Order::Leave(gone.id));
        }
        if self.tabs.is_empty() {
            self.over = true;
            return;
        }
        let opener = gone.popup.and_then(|p| self.tabs.iter().position(|t| t.id == p.0));
        if let Some(o) = opener.filter(|_| self.active == i) {
            self.active = o;
        } else if self.active > i || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.release_popups(gone.id);
        self.edit = None;
        self.redraw();
    }
    /// Loads no longer.
    fn stop(&mut self, i: usize) {
        let id = self.tabs[i].id;
        if let Some((h, _)) = self.tabs[i].coming.take() {
            if let Some(h) = self.host(h) {
                h.send(Order::Stop(id));
            }
        }
    }

    /// Starts a navigation that adds a history entry, or replaces the current.
    fn navigate(&mut self, i: usize, url: Url, request: Request, replace: bool) {
        if self.tabs[i].popup.is_some() {
            self.ask_popup(i, |p| Order::Navigate(p, At(url), request, replace));
            return;
        }
        self.remember_scroll(i);
        self.enter(i, Entry::new(url.clone()), replace);
        self.load(i, url, request);
    }
    /// Goes where the user wants to.
    fn visit(&mut self, i: usize, url: Url) {
        let tab = &self.tabs[i];
        let here = tab.url.as_ref().filter(|_| tab.popup.is_none() && !tab.is_loading());
        if url.fragment.is_some() && here.is_some_and(|u| u.without_fragment() == url.without_fragment()) {
            if let Some((h, p)) = self.place(i) {
                let trip = self.trip(i, url, Request::default());
                if let Some(h) = self.host(h).filter(|_| p.window.is_none()) {
                    return h.send(Order::Within(trip));
                }
                return;
            }
        }
        self.navigate(i, url, Request::default(), false);
    }

    /// Makes an entry the current one.
    fn enter(&mut self, i: usize, entry: Entry, replace: bool) {
        let tab = &mut self.tabs[i];
        if replace && !tab.history.is_empty() {
            tab.history[tab.index] = entry;
            return;
        }
        if !tab.history.is_empty() {
            tab.history.truncate(tab.index + 1);
            tab.index += 1;
        }
        tab.history.push(entry);
    }

    fn remember_scroll(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        if let Some(e) = tab.history.get_mut(tab.index).filter(|_| tab.host.is_some()) {
            e.scroll = tab.scroll;
        }
    }

    fn go(&mut self, i: usize, delta: i32) {
        if self.ask_popup(i, |p| Order::Go(p, delta)) {
            return;
        }
        self.remember_scroll(i);
        let tab = &mut self.tabs[i];
        let Some(index) = tab.index.checked_add_signed(delta as isize).filter(|&n| n < tab.history.len()) else { return };
        tab.index = index;
        let entry = &tab.history[index];
        let (url, step, scroll) = (entry.url.clone(), entry.state, entry.scroll);
        // Entries of the document that is shown only change its state.
        if entry.document == Some(tab.load) && !tab.is_loading() {
            let (id, host) = (tab.id, tab.host);
            if let Some(h) = host.and_then(|h| self.host(h)) {
                h.send(Order::Restore(id, step, scroll));
                self.edit = None;
                return self.redraw();
            }
        }
        self.load(i, url, Request::default());
    }

    fn reload(&mut self, i: usize) {
        if self.ask_popup(i, Order::Reload) {
            return;
        }
        self.remember_scroll(i);
        if let Some(url) = self.tabs[i].url().cloned() {
            self.load(i, url, Request { cache: CacheMode::NoCache, ..Default::default() });
        }
    }

    fn trip(&mut self, i: usize, url: Url, request: Request) -> Trip {
        let load = self.new_id();
        let tab = &self.tabs[i];
        Trip { tab: tab.id, load, url: At(url), request, index: tab.index, scroll: tab.history.get(tab.index).map_or((0.0, 0.0), |e| e.scroll) }
    }
    fn load(&mut self, i: usize, url: Url, request: Request) {
        self.edit = None;
        self.redraw();
        self.stop(i);
        let Some(id) = self.choose(i, &url) else { return };
        let trip = self.trip(i, url, request);
        self.tabs[i].coming = Some((id, trip.clone()));
        if let Some(h) = self.host(id) {
            h.send(Order::Load(trip));
        }
    }

    /// Keeps a file for the user, and says where it is.
    fn save(&mut self, url: &Url, name: &str, body: &[u8]) {
        let from_web = matches!(url.scheme.as_str(), "http" | "https");
        let saved = crate::downloads::save(&crate::downloads::folder(), name, body, from_web);
        self.status = Some(match saved {
            Ok(path) => format!("Saved as {}", path.display()),
            Err(e) => format!("Could not save {name}: {e}"),
        });
        self.redraw();
    }
    /// A navigation turned out to be a download, so that the page stays.
    fn stay(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        tab.coming = None;
        let Some(url) = tab.url.clone() else { return };
        let load = tab.load;
        if tab.index > 0 && tab.history[tab.index - 1].document == Some(load) {
            tab.history.remove(tab.index);
            tab.index -= 1;
        } else {
            (tab.history[tab.index].url, tab.history[tab.index].document) = (url, Some(load));
        }
    }

    /// Whether a page of that process may say that it has this address.
    fn may_be(&mut self, host: u64, url: &Url) -> bool {
        let s = site(url);
        self.single || s.is_empty() || self.host(host).is_some_and(|h| h.site == s)
    }
    /// Whether pages of that process may send the user there.
    fn may_lead(&mut self, host: u64, url: &Url) -> bool {
        url.scheme != "file" || self.may_be(host, url)
    }

    /// Does what a page wants. The process may be up to no good, so that it is
    /// only believed what concerns its own tabs.
    fn hear(&mut self, host: u64, s: Say) {
        let place = |p: Place| match p.window {
            None => (p.tab, None),
            Some(w) => (p.tab, Some((p.tab, w))),
        };
        match s {
            Say::Begin(ear) => {
                if let Some(h) = self.host(host) {
                    h.ear = Some(ear);
                    for o in std::mem::take(&mut h.early) {
                        h.send(o);
                    }
                }
            }
            Say::Arrived(id, load, url) => {
                let Some(i) = self.coming(host, id, load) else { return };
                if self.may_be(host, &url.0) {
                    let tab = &mut self.tabs[i];
                    let e = &mut tab.history[tab.index];
                    (e.url, e.document, e.state) = (url.0, Some(load), 0);
                }
                if let Some(h) = self.host(host) {
                    h.fresh = false;
                }
                self.redraw();
            }
            Say::Elsewhere(id, load, r) => {
                if let Some(i) = self.coming(host, id, load) {
                    self.pass_on(i, r);
                }
            }
            Say::Shown(id, load) => {
                let Some(i) = self.coming(host, id, load) else { return };
                let tab = &mut self.tabs[i];
                let old = tab.host.replace(host);
                (tab.load, tab.coming, tab.icon, tab.scroll) = (load, None, None, (0.0, 0.0));
                (tab.title, tab.url) = (String::new(), tab.url().cloned());
                if let Some(h) = old.filter(|h| *h != host).and_then(|h| self.host(h)) {
                    h.send(Order::Leave(id));
                }
                self.status = None;
                self.release_popups(id);
                self.redraw();
            }
            Say::Stay(id, load) => {
                if let Some(i) = self.coming(host, id, load) {
                    self.stay(i);
                    self.redraw();
                }
            }
            Say::Title(p, title, url) => {
                let (owner, popup) = place(p);
                let fits = |t: &&mut Tab| if popup.is_some() { t.popup == popup } else { t.id == owner && t.host == Some(host) };
                if popup.is_none() && !self.may_be(host, &url.0) {
                    return;
                }
                if popup.is_some() && self.shows(host, owner).is_none() {
                    return;
                }
                if let Some(t) = self.tabs.iter_mut().find(fits) {
                    t.title = title.chars().take(1000).collect();
                    if popup.is_some() {
                        t.history[0].url = url.0.clone();
                    }
                    t.url = Some(url.0);
                    self.redraw();
                }
            }
            Say::Gone(p) => {
                if let Some(i) = self.shows(host, p.tab).and_then(|_| self.tabs.iter().position(|t| t.popup.is_some() && t.popup == place(p).1)) {
                    self.close_tab(i);
                }
            }
            Say::Scroll(id, at) => {
                if let Some(i) = self.shows(host, id) {
                    self.tabs[i].scroll = at;
                }
            }
            Say::Icon(id, (w, h), b) => {
                let fits = w > 0 && h > 0 && w <= 256 && h <= 256 && b.len() == (w * h * 4) as usize;
                if let Some(i) = self.shows(host, id).filter(|_| fits) {
                    self.tabs[i].icon = Some(bitmap((w, h), b.as_chunks::<4>().0.to_vec()));
                    self.chrome_html.clear();
                    self.redraw();
                }
            }
            Say::Navigate(id, url, request, replace) => {
                if let Some(i) = self.of(host, id).filter(|_| self.may_lead(host, &url.0)) {
                    self.navigate(i, url.0, request, replace);
                }
            }
            Say::OpenTab(url) => {
                if self.may_lead(host, &url.0) {
                    self.open_tab(Some(url.0), false);
                }
            }
            Say::Popup(id, w) => {
                if let Some(i) = self.shows(host, id) {
                    self.open_popup(i, w);
                    self.redraw();
                }
            }
            Say::SetUrl(id, url, replace, state) => {
                let Some(i) = self.of(host, id).filter(|_| self.may_be(host, &url.0)) else { return };
                self.remember_scroll(i);
                let tab = &self.tabs[i];
                let document = tab.history.get(tab.index).and_then(|e| e.document);
                self.enter(i, Entry { url: url.0, scroll: tab.scroll, state, document }, replace);
                self.redraw();
            }
            Say::Go(id, n) => {
                if let Some(i) = self.of(host, id) {
                    self.go(i, n);
                }
            }
            Say::Reload(id) => {
                if let Some(i) = self.of(host, id) {
                    self.reload(i);
                }
            }
            Say::Close(id) => {
                if let Some(i) = self.of(host, id).filter(|i| self.tabs[*i].history.len() < 2) {
                    self.close_tab(i);
                }
            }
            Say::Copy(s) => copy(s),
            Say::Status(s) => {
                self.status = Some(s);
                self.redraw();
            }
            Say::Save(url, name, body) => self.save(&url.0, &name, &body),
            Say::Fullscreen(id, on) => {
                // A window asks through the page that opened it.
                let shown = &self.tabs[self.active];
                let is = self.watched.is_some_and(|w| w.0 == host) && (shown.id == id || shown.popup.is_some_and(|p| p.0 == id));
                if on && is {
                    self.set_fullscreen(Some(shown.id));
                } else if !on {
                    self.set_fullscreen(None);
                }
            }
            Say::Hover(cursor, link) => {
                if self.watched.is_some_and(|w| w.0 == host) && self.over_page {
                    self.set_cursor(&cursor);
                    if link != self.status {
                        self.status = link;
                        self.redraw();
                    }
                }
            }
            Say::Lines(p, w, h, from, b) => {
                self.owed.push(host);
                let active = &mut self.tabs[self.active];
                // Nobody has such a screen.
                if self.watched != Some((host, p)) || w as usize * h as usize > 1 << 28 {
                    return if !self.waiting && !self.dirty { self.pay() };
                }
                let c = &mut active.picture;
                if (c.width, c.height) != (w as i32, h as i32) {
                    *c = Canvas::new(w as i32, h as i32);
                    c.pixels.fill([255; 4]);
                }
                for (d, s) in c.pixels.iter_mut().skip(from as usize * w as usize).zip(b.as_chunks::<4>().0) {
                    *d = *s;
                }
                self.redraw();
            }
        }
    }
    /// The tab that loads something in that process.
    fn coming(&mut self, host: u64, id: u64, load: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id && t.coming.as_ref().is_some_and(|(h, c)| *h == host && c.load == load))
    }
    /// The tab that shows a page of that process.
    fn shows(&mut self, host: u64, id: u64) -> Option<usize> {
        self.tab(id).filter(|i| self.tabs[*i].host == Some(host))
    }
    /// The tab whose page that process speaks for: the one that comes, or else
    /// the one that is shown.
    fn of(&mut self, host: u64, id: u64) -> Option<usize> {
        self.tab(id).filter(|i| self.tabs[*i].host == Some(host) || self.tabs[*i].coming.as_ref().is_some_and(|c| c.0 == host))
    }
    /// A document is of another site than the one that was asked for it.
    fn pass_on(&mut self, i: usize, r: Response) {
        let Some((from, trip)) = self.tabs[i].coming.clone() else { return };
        let name = site(&r.url);
        let known = self.hosts.iter().any(|h| h.site == name);
        let id = self.tabs[i].id;
        // One that has shown nothing yet can be of that site instead.
        let to = if !known && self.host(from).is_some_and(|h| h.fresh) {
            self.assign(from, name);
            from
        } else {
            if let Some(h) = self.host(from) {
                h.send(Order::Stop(id));
            }
            let Some(to) = self.choose(i, &r.url) else { return };
            to
        };
        self.tabs[i].coming = Some((to, trip.clone()));
        if let Some(h) = self.host(to) {
            h.send(Order::Commit(trip, r));
        }
    }
    /// A process has come to its end, and what it showed is gone.
    fn ended(&mut self, host: u64) {
        self.hosts.retain(|h| h.id != host);
        if self.watched.is_some_and(|w| w.0 == host) {
            self.watched = None;
        }
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            let lost = t.host == Some(host);
            if t.coming.as_ref().is_some_and(|c| c.0 == host) {
                t.coming = None;
            } else if !lost {
                continue;
            }
            if lost {
                t.host = None;
            }
            self.crashed(i);
            let id = self.tabs[i].id;
            for j in 0..self.tabs.len() {
                if self.tabs[j].popup.is_some_and(|p| p.0 == id) {
                    self.tabs[j].popup = None;
                    self.crashed(j);
                }
            }
        }
        if self.hosts.is_empty() && self.single {
            self.new_host();
        }
        self.redraw();
    }
    /// Shows that a page is no more.
    fn crashed(&mut self, i: usize) {
        let (w, h) = self.room.size;
        let v = Viewport { width: w as f32 / self.scale(), height: h as f32 / self.scale(), scale: self.scale(), dark: self.dark(), ..Default::default() };
        let mut p = Page::plain(&Url::parse("about:crashed").expect("a valid URL"), CRASHED, v, &self.env);
        p.update();
        let mut c = Canvas::new(w as i32, h as i32);
        p.paint(&mut c);
        self.tabs[i].picture = c;
        self.tabs[i].load = 0;
    }

    // ---- browser controls ---------------------------------------------

    fn start_editing(&mut self) {
        let url = self.tabs[self.active].url().filter(|u| u.scheme != "about").map(|u| u.to_string());
        let text: Vec<char> = url.unwrap_or_default().chars().collect();
        self.edit = Some(Edit { caret: text.len(), all_selected: !text.is_empty(), text });
        self.send(Order::Blur());
        self.redraw();
    }

    fn commit_edit(&mut self) {
        let Some(e) = self.edit.take() else { return };
        let text: String = e.text.iter().collect();
        let text = text.trim();
        if text.is_empty() {
            return self.redraw();
        }
        // Anything that is not an address becomes a search, using a results
        // page that works without scripts.
        let url = parse_location(text).or_else(|| {
            let q = rustium_url::percent_encode(text, rustium_url::component_set);
            Url::parse(&format!("https://html.duckduckgo.com/html/?q={q}")).ok()
        });
        if let Some(u) = url {
            self.visit(self.active, u);
        }
    }

    fn build_chrome(&self) -> String {
        let mut h = format!("<!doctype html><style>{CHROME_CSS}</style><div class=tabs>");
        for (i, t) in self.tabs.iter().enumerate() {
            let on = if i == self.active { " on" } else { "" };
            let icon = if t.icon.is_some() {
                format!("<img src=\"icon:{}\">", t.id)
            } else {
                format!("<span class=\"dot{}\"></span>", if t.is_loading() { " busy" } else { "" })
            };
            h.push_str(&format!(
                "<div class=\"tab{on}\" id=\"tab:{i}\">{icon}<span class=name>{}</span><span class=x id=\"close:{i}\">{CROSS}</span></div>",
                escape(&t.title())
            ));
        }
        let tab = &self.tabs[self.active];
        let off = |enabled: bool| if enabled { "" } else { " off" };
        h.push_str(&format!(
            "<div class=btn id=newtab>{PLUS}</div></div><div class=bar><div class=\"btn{}\" id=back>{BACK}</div>\
             <div class=\"btn{}\" id=forward>{FORWARD}</div><div class=btn id=reload>{}</div>",
            off(tab.index > 0),
            off(tab.index + 1 < tab.history.len()),
            if tab.is_loading() { CROSS } else { RELOAD },
        ));
        match &self.edit {
            Some(e) => {
                let (before, after) = e.text.split_at(e.caret);
                let s = |c: &[char]| escape(&c.iter().collect::<String>());
                let body = if e.all_selected {
                    format!("<span class=sel>{}</span>", s(&e.text))
                } else {
                    format!("{}<span class=caret></span>{}", s(before), s(after))
                };
                h.push_str(&format!("<div id=omni class=edit>{body}</div>"));
            }
            None => {
                let shown = match tab.url() {
                    Some(u) if u.scheme == "about" => "<i>Search or type a URL</i>".to_string(),
                    Some(u) => {
                        let full = u.to_string();
                        let host = u.host_str();
                        // The host stands out from the rest of the address.
                        match full.find(&host).filter(|_| !host.is_empty()) {
                            Some(at) => {
                                let scheme = if u.scheme == "https" { "" } else { &full[..at] };
                                let rest = &full[at + host.len()..];
                                format!("<i>{}</i>{}<i>{}</i>", escape(scheme), escape(&host), escape(rest))
                            }
                            None => escape(&full),
                        }
                    }
                    None => String::new(),
                };
                h.push_str(&format!("<div id=omni>{shown}</div>"));
            }
        }
        h.push_str("</div>");
        h
    }

    /// Rebuilds the controls if anything they show has changed.
    fn update_chrome(&mut self) {
        let (w, _) = self.window_size();
        let viewport = Viewport { width: w.max(1.0), height: CHROME_HEIGHT, scale: self.scale(), dark: self.dark(), ..Default::default() };
        let html = self.build_chrome();
        if self.chrome.is_none() || html != self.chrome_html {
            let url = Url::parse("about:chrome").expect("a valid URL");
            let mut page = Page::plain(&url, &html, viewport, &self.env);
            for t in &self.tabs {
                if let Some(b) = &t.icon {
                    page.add_image(&format!("icon:{}", t.id), b.clone());
                }
            }
            self.chrome = Some(page);
            self.chrome_html = html;
        }
        let (x, y) = self.mouse;
        let bar = self.bar();
        if let Some(c) = &mut self.chrome {
            c.set_viewport(viewport);
            c.update();
            c.hover(x, if y < bar { y } else { -1.0 });
            c.update();
        }
        let title = format!("{} - Rustium", self.tabs[self.active].title());
        if title != self.title {
            self.bell.title(&title);
            self.title = title;
        }
    }

    fn click_chrome(&mut self, middle: bool) {
        let (x, y) = self.mouse;
        let id = self.chrome.as_mut().and_then(|c| c.id_at(x, y)).unwrap_or_default();
        let index = |s: &str| s.parse::<usize>().unwrap_or(usize::MAX);
        if let Some(i) = id.strip_prefix("close:") {
            return self.close_tab(index(i));
        }
        if let Some(i) = id.strip_prefix("tab:").map(index).filter(|&i| i < self.tabs.len()) {
            if middle {
                return self.close_tab(i);
            }
            self.active = i;
            self.edit = None;
            return self.redraw();
        }
        match id.as_str() {
            "newtab" => self.open_tab(None, true),
            "back" => self.go(self.active, -1),
            "forward" => self.go(self.active, 1),
            "reload" if self.tabs[self.active].is_loading() => self.stop(self.active),
            "reload" => self.reload(self.active),
            "omni" => match &mut self.edit {
                Some(e) => e.all_selected = false,
                None => self.start_editing(),
            },
            _ => {}
        }
        self.redraw();
    }

    // ---- drawing ------------------------------------------------------

    fn draw(&mut self) {
        if self.fullscreen.is_some_and(|t| t != self.tabs[self.active].id) {
            self.set_fullscreen(None);
        }
        let (w, h) = self.look.size;
        if w == 0 || h == 0 {
            return;
        }
        self.update_chrome();
        let top = self.bar_pixels().min(h) as i32;
        let mut all = Canvas::new(w as i32, top);
        if let Some(c) = self.chrome.as_mut().filter(|_| top > 0) {
            c.paint(&mut all);
        }
        let row = w as usize;
        all.pixels.resize(row * h as usize, [255; 4]);
        all.height = h as i32;
        // It may still have the size that the window had before.
        let page = &self.tabs[self.active].picture;
        let n = row.min(page.width as usize);
        if n > 0 {
            for (to, from) in all.pixels.chunks_exact_mut(row).skip(top as usize).zip(page.pixels.chunks_exact(page.width as usize)) {
                to[..n].copy_from_slice(&from[..n]);
                to[n..].fill(from[n - 1]);
            }
        }
        if let Some(s) = self.status.clone() {
            self.draw_status(&s, &mut all);
        }
        // Only the lines that are new go to the window.
        if let Some((from, to)) = changed(&self.shown, &all) {
            self.bell.lines((w, h), from as u32, all.pixels[from * row..to * row].as_flattened().to_vec());
            self.waiting = true;
        }
        self.shown = all;
    }

    /// The address of the hovered link, in the bottom left corner.
    fn draw_status(&mut self, text: &str, content: &mut Canvas) {
        let html = format!(
            "<!doctype html><body style=\"margin:0;height:100%;font:12px/20px 'Segoe UI';color:#5f6368;background:#f1f3f4\">\
             <div style=\"padding:0 8px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis\">{}</div>",
            escape(text)
        );
        let scale = self.scale();
        let width = (text.chars().count() as f32 * 6.5 + 20.0).min(self.window_size().0 * 0.6);
        let v = Viewport { width, height: 20.0, scale, dark: false, ..Default::default() };
        let url = Url::parse("about:status").expect("a valid URL");
        let mut p = Page::plain(&url, &html, v, &self.env);
        p.update();
        let (w, h) = ((width * scale) as i32, (20.0 * scale) as i32);
        let mut c = Canvas::new(w, h);
        p.paint(&mut c);
        for y in 0..h.min(content.height) {
            let to = ((content.height - h.min(content.height) + y) * content.width) as usize;
            let n = w.min(content.width) as usize;
            let from = (y * w) as usize;
            content.pixels[to..to + n].copy_from_slice(&c.pixels[from..from + n]);
        }
    }

    // ---- input --------------------------------------------------------

    /// The pointer in page coordinates, if it is over the page.
    fn page_mouse(&self) -> Option<(f32, f32)> {
        let (x, y) = self.mouse;
        (y >= self.bar()).then(|| (x / self.zoom, (y - self.bar()) / self.zoom))
    }
    fn set_cursor(&mut self, c: &str) {
        if c != self.cursor {
            self.cursor = c.to_string();
            self.bell.cursor(c);
        }
    }

    fn pointer_moved(&mut self) {
        if let Some((x, y)) = self.page_mouse() {
            self.over_page = true;
            let keys = self.keys;
            return self.send(Order::Moved(x, y, keys));
        }
        if std::mem::take(&mut self.over_page) {
            self.send(Order::Left());
            self.status = None;
        }
        self.set_cursor("default");
        self.redraw();
    }

    fn pressed(&mut self, button: Button) {
        match button {
            Button::Back => return self.go(self.active, -1),
            Button::Forward => return self.go(self.active, 1),
            _ => {}
        }
        let Some(number) = button_number(button) else { return };
        let Some((x, y)) = self.page_mouse() else {
            if button != Button::Right {
                self.click_chrome(button == Button::Middle);
            }
            return;
        };
        if self.edit.take().is_some() {
            self.redraw();
        }
        let keys = self.keys;
        self.send(Order::Button(x, y, number, true, keys));
    }

    fn released(&mut self, button: Button) {
        let (x, y) = (self.mouse.0 / self.zoom, (self.mouse.1 - self.bar()) / self.zoom);
        let Some(n) = button_number(button) else { return };
        let keys = self.keys;
        self.send(Order::Button(x, y, n, false, keys));
    }

    fn wheel(&mut self, dx: f32, dy: f32) {
        let Some((x, y)) = self.page_mouse() else { return };
        let keys = self.keys;
        self.send(Order::Wheel(x, y, dx, dy, keys));
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(0.25, 5.0);
        self.redraw();
    }

    fn key(&mut self, event: &Pressed) {
        let (key, text) = (event.key.as_str(), event.text.as_deref());
        let [ctrl, shift, alt, _] = self.keys;
        if ctrl && !alt {
            let n = self.tabs.len();
            match key {
                "Tab" => {
                    self.active = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                    self.edit = None;
                    return self.redraw();
                }
                c if !event.named => {
                    let editing = self.edit.is_some();
                    match c.to_lowercase().as_str() {
                        "t" => self.open_tab(None, true),
                        "w" => return self.close_tab(self.active),
                        "l" => self.start_editing(),
                        "r" => self.reload(self.active),
                        "=" | "+" => self.set_zoom(self.zoom * 1.1),
                        "-" => self.set_zoom(self.zoom / 1.1),
                        "0" => self.set_zoom(1.0),
                        "a" if editing => self.edit.iter_mut().for_each(|e| e.all_selected = true),
                        "c" if editing => {
                            if let Some(e) = self.edit.as_ref().filter(|e| e.all_selected) {
                                copy(e.text.iter().collect());
                            }
                        }
                        "v" if editing => {
                            let t = clip();
                            self.insert(t.trim());
                        }
                        c => return self.key_in_page(event, c),
                    }
                    return self.redraw();
                }
                _ => {}
            }
        }
        if alt {
            match key {
                "ArrowLeft" => return self.go(self.active, -1),
                "ArrowRight" => return self.go(self.active, 1),
                _ => {}
            }
        }
        if self.fullscreen.is_some() && matches!(key, "Escape" | "F11") {
            self.send(Order::EndFullscreen());
            return self.set_fullscreen(None);
        }
        if key == "F5" {
            return self.reload(self.active);
        }
        if self.edit.is_some() {
            self.key_in_address_bar(key, text);
            return self.redraw();
        }
        self.key_in_page(event, "");
    }

    /// Gives a key to the page. `shortcut` is the letter pressed with Ctrl.
    fn key_in_page(&mut self, event: &Pressed, shortcut: &str) {
        let keys = self.keys;
        let text = if shortcut == "v" { clip() } else { String::new() };
        self.send(Order::Press(event.clone(), keys, shortcut.to_string(), text));
    }

    /// Inserts text into the address bar.
    fn insert(&mut self, text: &str) {
        if let Some(e) = &mut self.edit {
            if e.all_selected {
                e.text.clear();
                e.caret = 0;
                e.all_selected = false;
            }
            for c in text.chars().filter(|c| !c.is_control()) {
                e.text.insert(e.caret, c);
                e.caret += 1;
            }
        }
    }

    fn key_in_address_bar(&mut self, key: &str, text: Option<&str>) {
        let Some(e) = &mut self.edit else { return };
        let all = std::mem::take(&mut e.all_selected);
        match key {
            "Enter" => self.commit_edit(),
            "Escape" => self.edit = None,
            "Backspace" | "Delete" if all => {
                e.text.clear();
                e.caret = 0;
            }
            "Backspace" if e.caret > 0 => {
                e.caret -= 1;
                e.text.remove(e.caret);
            }
            "Delete" if e.caret < e.text.len() => drop(e.text.remove(e.caret)),
            "ArrowLeft" => e.caret = if all { 0 } else { e.caret.saturating_sub(1) },
            "ArrowRight" => e.caret = (e.caret + 1).min(e.text.len()),
            "Home" => e.caret = 0,
            "End" => e.caret = e.text.len(),
            _ => match text.filter(|t| !t.chars().all(char::is_control)) {
                Some(t) => {
                    e.all_selected = all;
                    let t = t.to_string();
                    self.insert(&t);
                }
                None => e.all_selected = all,
            },
        }
    }
}

/// The number that scripts know a mouse button by.
fn button_number(b: Button) -> Option<i32> {
    match b {
        Button::Left => Some(0),
        Button::Middle => Some(1),
        Button::Right => Some(2),
        _ => None,
    }
}

fn copy(text: String) {
    if !text.is_empty() {
        desk::set_clip(vec![("text/plain".into(), text.into_bytes())]);
    }
}

impl App {
    fn input(&mut self, i: Input) {
        match i {
            Input::Say(h, s) => self.hear(h, s),
            Input::Ended(h) => self.ended(h),
            Input::Event(e) => self.event(e),
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Look(l) => {
                self.look = l;
                return self.redraw();
            }
            Event::Close => return self.over = true,
            Event::Modifiers(m) => return self.keys = m,
            Event::Shown => {
                self.waiting = false;
                return self.pay();
            }
            _ if self.tabs.is_empty() => return,
            _ => {}
        }
        match event {
            Event::Moved(x, y) => {
                self.mouse = (x, y);
                self.pointer_moved();
            }
            Event::Button(b, true) => self.pressed(b),
            Event::Button(b, false) => self.released(b),
            Event::Wheel(dx, dy) => {
                let [ctrl, shift, ..] = self.keys;
                if ctrl {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else if shift {
                    self.wheel(-dy, -dx);
                } else {
                    self.wheel(-dx, -dy);
                }
            }
            Event::Key(k, true) => self.key(&k),
            Event::Key(k, false) if self.edit.is_none() => {
                let keys = self.keys;
                self.send(Order::Release(k, keys));
            }
            _ => {}
        }
    }
}
