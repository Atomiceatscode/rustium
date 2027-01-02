//! The side that has the pages of one site, usually in a process of its own
//! that may do next to nothing. The browser says what the user does and where
//! tabs go, and hears what pages want and what they look like.

use crate::window::{Look, Pressed};
use rustium_css::style::Cursor;
use rustium_css::Viewport;
use rustium_engine::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use rustium_engine::{desk, error_page, Action, Env, Key as PageKey, Modifiers, Page, Shared};
use rustium_gate::{choices, packs, Gate};
use rustium_net::{site, At, Request, Response};
use rustium_paint::{Bitmap, Canvas};
use std::collections::HashMap;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8";

/// What a tab shows: its own page, or a window that the page of another tab
/// has opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub tab: u64,
    pub window: Option<u32>,
}
/// What pages are drawn on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Room {
    /// In pixels.
    pub size: (u32, u32),
    /// The zoom included.
    pub scale: f32,
    pub zoom: f32,
    pub look: Look,
}
/// A document to load.
#[derive(Clone, Debug)]
pub struct Trip {
    pub tab: u64,
    pub load: u64,
    pub url: At,
    pub request: Request,
    /// How many entries of the history come before it, and where to scroll.
    pub index: usize,
    pub scroll: (f32, f32),
}
pub type Keys = [bool; 4];

/// What the browser wants from the pages.
pub enum Order {
    Room(Room),
    /// All pages from now on are of this site, if it has a name.
    Site(String),
    Load(Trip),
    /// The same, with the answer that another process got.
    Commit(Trip, Response),
    /// Goes to another fragment of the document, or loads it if it is not.
    Within(Trip),
    /// Goes to a step in the history of the document.
    Restore(u64, u32, (f32, f32)),
    /// Forgets what is loading.
    Stop(u64),
    /// The tab shows something else now, or nothing.
    Leave(u64),
    Navigate(Place, At, Request, bool),
    Go(Place, i32),
    Reload(Place),
    Close(Place),
    /// What the user sees, if it is of this side.
    Show(Option<Place>),
    /// The last picture has arrived.
    Drawn(),
    Moved(f32, f32, Keys),
    Left(),
    Button(f32, f32, i32, bool, Keys),
    Wheel(f32, f32, f32, f32, Keys),
    /// The letter is that of a shortcut, if it is one. Then there may be text
    /// to paste.
    Press(Pressed, Keys, String, String),
    Release(Pressed, Keys),
    Blur(),
    EndFullscreen(),
}
/// What pages have to say.
pub enum Say {
    Begin(u32),
    /// The document that was loaded is another one, or has another address.
    Arrived(u64, u64, At),
    /// It is for another process to show.
    Elsewhere(u64, u64, Response),
    /// It can be seen now.
    Shown(u64, u64),
    /// It was a file for the user.
    Stay(u64, u64),
    Title(Place, String, At),
    Gone(Place),
    Scroll(u64, (f32, f32)),
    Icon(u64, (u32, u32), Vec<u8>),
    Navigate(u64, At, Request, bool),
    OpenTab(At),
    Popup(u64, u32),
    SetUrl(u64, At, bool, u32),
    Go(u64, i32),
    Reload(u64),
    Close(u64),
    Copy(String),
    Status(String),
    Save(At, String, Vec<u8>),
    Fullscreen(u64, bool),
    Hover(String, Option<String>),
    /// Lines of the picture: how wide, how many in all, the first, the bytes.
    Lines(Place, u32, u32, u32, Vec<u8>),
}
packs! {
    Place { tab, window }
    Room { size, scale, zoom, look }
    Trip { tab, load, url, request, index, scroll }
}
choices! {
    Order {
        Room(a), Site(a), Load(a), Commit(a, b), Within(a), Restore(a, b, c), Stop(a), Leave(a), Navigate(a, b, c, d), Go(a, b), Reload(a),
        Close(a), Show(a), Drawn(), Moved(a, b, c), Left(), Button(a, b, c, d, e), Wheel(a, b, c, d, e), Press(a, b, c, d), Release(a, b),
        Blur(), EndFullscreen(),
    }
    Say {
        Begin(a), Arrived(a, b, c), Elsewhere(a, b, c), Shown(a, b), Stay(a, b), Title(a, b, c), Gone(a), Scroll(a, b), Icon(a, b, c),
        Navigate(a, b, c, d), OpenTab(a), Popup(a, b), SetUrl(a, b, c, d), Go(a, b), Reload(a), Close(a), Copy(a), Status(a), Save(a, b, c),
        Fullscreen(a, b), Hover(a, b), Lines(a, b, c, d, e),
    }
}

/// The topic of what pages say.
pub const TOPIC: &str = "view";

#[derive(Default)]
struct Tab {
    page: Option<Page>,
    /// The page being loaded, shown once its style sheets have arrived.
    incoming: Option<Page>,
    /// The current load, until its document arrives, and what it is for.
    loading: Option<Trip>,
    /// Loads whose replies belong to these pages.
    load: Option<LoadId>,
    coming: Option<Trip>,
    /// The windows of the page, with their titles and addresses.
    windows: HashMap<u32, (String, String)>,
    /// What was said of the page last.
    told: (String, String),
    scroll: (f32, f32),
}
impl Tab {
    /// The page that scripts act for: the one loading, or else the one shown.
    fn newest(&mut self) -> Option<&mut Page> {
        self.incoming.as_mut().or(self.page.as_mut())
    }
}

struct Pages {
    env: Env,
    gate: Arc<Gate>,
    logging: bool,
    site: String,
    room: Room,
    tabs: HashMap<u64, Tab>,
    shown: Option<Place>,
    /// What the browser has of the picture.
    sent: Canvas,
    /// Something has to be drawn, and the last picture is still on its way.
    dirty: bool,
    waiting: bool,
    downloads: Vec<LoadId>,
    hover: (String, Option<String>),
}

/// What there is to do.
enum Input {
    Reply(Reply),
    Order(Order),
}

/// Runs pages until the gate closes.
pub fn run(scripting: bool, logging: bool, gate: Arc<Gate>) {
    let (tx, rx) = channel::<Input>();
    let replies = Mutex::new(tx.clone());
    let fetcher = Fetcher::new(move |r| drop(replies.lock().unwrap_or_else(|e| e.into_inner()).send(Input::Reply(r))));
    let env = Shared::new(fetcher);
    env.scripting.set(scripting);
    env.popups.set(false);
    crate::dialogs::through(gate.clone());
    let tx = Mutex::new(tx);
    let ear = gate.hear(move |o: Order| tx.lock().unwrap_or_else(|e| e.into_inner()).send(Input::Order(o)).is_ok());
    gate.tell(TOPIC, &Say::Begin(ear));
    let mut all = Pages {
        env,
        gate,
        logging,
        site: String::new(),
        room: Room::default(),
        tabs: HashMap::new(),
        shown: None,
        sent: Canvas::new(0, 0),
        dirty: false,
        waiting: false,
        downloads: Vec::new(),
        hover: Default::default(),
    };
    loop {
        if all.may_draw() {
            all.dirty = false;
            let start = Instant::now();
            all.draw();
            if std::env::var_os("RUSTIUM_TIMING").is_some() {
                eprintln!("frame: {:.1} ms", start.elapsed().as_secs_f32() * 1000.0);
            }
        }
        // Input goes first even if a page always has something to do.
        let wait = match all.prepare() {
            Some(w) => w.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)),
            None => Duration::from_secs(3600),
        };
        let mut next = match rx.recv_timeout(if all.may_draw() { Duration::ZERO } else { wait }) {
            Ok(i) => Some(i),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let start = Instant::now();
        while let Some(i) = next {
            match i {
                Input::Reply(r) => all.receive(r),
                Input::Order(o) => all.order(o),
            }
            // Though not for so long that nothing is drawn.
            next = if start.elapsed() < Duration::from_millis(8) { rx.try_recv().ok() } else { None };
        }
    }
}

fn modifiers(k: Keys) -> Modifiers {
    crate::window::modifiers(k)
}
/// A key as pages get it.
fn page_key(e: &Pressed, keys: Modifiers) -> PageKey {
    let text = e.text.as_ref().filter(|t| (!keys.ctrl || keys.alt) && !t.chars().any(char::is_control));
    PageKey { key: e.key.clone(), code: e.code.clone(), text: text.cloned(), repeat: e.repeat }
}

impl Pages {
    fn say(&self, s: Say) {
        self.gate.tell(TOPIC, &s);
    }
    fn may_draw(&self) -> bool {
        self.dirty && !self.waiting && self.shown.is_some() && !self.room.look.minimized
    }
    fn viewport(&self) -> Viewport {
        let r = &self.room;
        let scale = r.look.scale.max(0.1);
        let css = |v: u32| (v as f32 / r.scale.max(0.01)).max(1.0);
        Viewport {
            screen: r.look.monitor.map_or((0.0, 0.0), |s| (s.0 as f32 / scale, s.1 as f32 / scale)),
            width: css(r.size.0),
            height: css(r.size.1),
            scale: r.scale,
            dark: r.look.dark,
            ..Default::default()
        }
    }

    /// Does something with what is in a place.
    fn with<R>(&mut self, p: Place, f: impl FnOnce(&mut Page) -> R) -> Option<R> {
        let page = self.tabs.get_mut(&p.tab)?.page.as_mut()?;
        match p.window {
            None => Some(f(page)),
            Some(w) => page.within(w, f),
        }
    }
    /// The same with what the user sees, after which it is drawn.
    fn with_shown<R>(&mut self, f: impl FnOnce(&mut Page) -> R) -> Option<R> {
        let p = self.shown?;
        let r = self.with(p, f);
        self.pump(p.tab);
        self.dirty = true;
        r
    }
    fn act(&mut self, p: Place, a: Action) {
        self.with(p, |p| p.actions.push(a));
        self.pump(p.tab);
    }

    fn order(&mut self, o: Order) {
        match o {
            Order::Room(r) => {
                self.room = r;
                self.dirty = true;
            }
            Order::Site(s) => {
                self.site = s;
                rustium_engine::wake(&self.env.fetcher);
            }
            Order::Load(t) => self.load(t),
            Order::Commit(t, r) => {
                let (load, tab) = (LoadId(t.load), t.tab);
                self.tabs.entry(tab).or_default().loading = Some(t);
                self.commit(tab, load, Ok(r));
            }
            Order::Within(t) => {
                let tab = t.tab;
                let there = self.tabs.get_mut(&tab).and_then(Tab::newest).is_some_and(|p| p.navigate_within(&t.url.0));
                if !there {
                    return self.load(t);
                }
                self.pump(tab);
                self.dirty = true;
            }
            Order::Restore(tab, step, (x, y)) => {
                self.with(Place { tab, window: None }, |p| {
                    p.restore(step);
                    p.update();
                    p.scroll_to(x, y);
                });
                self.pump(tab);
                self.dirty = true;
            }
            Order::Stop(tab) => {
                if let Some(t) = self.tabs.get_mut(&tab) {
                    (t.loading, t.incoming, t.coming) = (None, None, None);
                }
            }
            Order::Leave(tab) => {
                if let Some(p) = self.tabs.remove(&tab).and_then(|t| t.page) {
                    self.leave(p);
                }
            }
            Order::Navigate(p, url, request, replace) => self.act(p, Action::Navigate { url: url.0, request, replace }),
            Order::Go(p, n) => self.act(p, Action::Go(n)),
            Order::Reload(p) => self.act(p, Action::Reload),
            Order::Close(p) => self.act(p, Action::Close),
            Order::Show(p) => {
                self.shown = p;
                (self.sent, self.dirty) = (Canvas::new(0, 0), true);
                self.hover = Default::default();
            }
            Order::Drawn() => self.waiting = false,
            Order::Moved(x, y, keys) => {
                if let Some((cursor, link)) = self.with_shown(|p| p.mouse_move(x, y, modifiers(keys))) {
                    let icon = match cursor {
                        Cursor::Auto => "default",
                        c => c.keyword(),
                    };
                    let now = (icon.to_string(), link);
                    if now != self.hover {
                        self.say(Say::Hover(now.0.clone(), now.1.clone()));
                        self.hover = now;
                    }
                }
            }
            Order::Left() => {
                self.with_shown(|p| p.mouse_leave());
                self.hover = Default::default();
            }
            Order::Button(x, y, n, true, keys) => drop(self.with_shown(|p| p.mouse_down(x, y, n, modifiers(keys)))),
            Order::Button(x, y, n, false, keys) => drop(self.with_shown(|p| p.mouse_up(x, y, n, modifiers(keys)))),
            Order::Wheel(x, y, dx, dy, keys) => drop(self.with_shown(|p| p.wheel(x, y, dx, dy, modifiers(keys)))),
            Order::Press(k, keys, shortcut, clip) => self.key(&k, modifiers(keys), &shortcut, &clip),
            Order::Release(k, keys) => drop(self.with_shown(|p| p.key_up(&page_key(&k, modifiers(keys)), modifiers(keys)))),
            Order::Blur() => drop(self.with_shown(|p| p.blur())),
            Order::EndFullscreen() => drop(self.with_shown(|p| p.end_fullscreen())),
        }
    }

    // ---- loading ------------------------------------------------------

    fn load(&mut self, t: Trip) {
        let tab = self.tabs.entry(t.tab).or_default();
        let mut request = t.request.clone();
        request.headers.push(("Accept".into(), ACCEPT.into()));
        let job = Job { load: LoadId(t.load), kind: Kind::Document, url: t.url.0.clone(), request, initiator: None };
        (tab.incoming, tab.coming, tab.loading) = (None, None, Some(t));
        self.env.fetcher.send(job);
        rustium_engine::prepare();
    }

    /// Makes a page of a document that has arrived.
    fn commit(&mut self, id: u64, load: LoadId, result: Result<Response, String>) {
        let viewport = self.viewport();
        let Some(tab) = self.tabs.get_mut(&id) else { return };
        let Some(trip) = tab.loading.take() else { return };
        let mut page = match result {
            Ok(r) => {
                if let Some(name) = rustium_engine::attachment(&r).filter(|_| trip.index > 0) {
                    self.say(Say::Stay(id, load.0));
                    return self.say(Say::Save(At(r.url.clone()), name, r.body.clone()));
                }
                if site(&r.url) != self.site && !site(&r.url).is_empty() {
                    return self.say(Say::Elsewhere(id, load.0, r));
                }
                self.say(Say::Arrived(id, load.0, At(r.url.clone())));
                Page::new(load, &r, viewport, &self.env)
            }
            Err(e) => {
                self.say(Say::Arrived(id, load.0, trip.url.clone()));
                Page::web(load, &trip.url.0, &error_page(&trip.url.0, &e), viewport, &self.env)
            }
        };
        if let Some(r) = &trip.request.referrer {
            page.set_referrer(&r.to_string());
        }
        page.set_history(trip.index);
        if let Some(tab) = self.tabs.get_mut(&id) {
            (tab.incoming, tab.coming) = (Some(page), Some(trip));
        }
    }

    fn receive(&mut self, reply: Reply) {
        if let Some(k) = self.downloads.iter().position(|&l| l == reply.load) {
            self.downloads.remove(k);
            match (reply.kind, reply.result) {
                (Kind::Download(name), Ok(Payload::Response(r))) => {
                    let known = rustium_engine::attachment(&r);
                    let name = if name.is_empty() { known.unwrap_or_else(|| r.url.pathname().rsplit('/').next().unwrap_or("").to_string()) } else { name };
                    self.say(Say::Save(At(r.url.clone()), name, r.body));
                }
                (_, Err(e)) => self.say(Say::Status(format!("Download failed: {e}"))),
                _ => {}
            }
            return;
        }
        let ours = |t: &Tab| t.loading.as_ref().is_some_and(|l| l.load == reply.load.0) || t.page.iter().chain(&t.incoming).any(|p| p.expects(reply.load));
        // Replies for pages that were left are dropped.
        let Some(id) = self.tabs.iter().find(|t| ours(t.1)).map(|t| *t.0) else { return };
        let Some(tab) = self.tabs.get_mut(&id) else { return };
        match reply.kind {
            Kind::Document if tab.loading.as_ref().is_some_and(|l| l.load == reply.load.0) => match reply.result {
                Ok(Payload::Response(r)) => self.commit(id, reply.load, Ok(r)),
                Ok(_) => return,
                Err(e) => self.commit(id, reply.load, Err(e)),
            },
            Kind::Icon => {
                if let Ok(Payload::Image(b, _)) = reply.result {
                    let b = small(&b);
                    let bytes = b.pixels.as_flattened().to_vec();
                    self.say(Say::Icon(id, (b.width, b.height), bytes));
                }
            }
            _ => {
                let page = match &mut tab.incoming {
                    Some(p) if p.expects(reply.load) => Some(p),
                    _ => tab.page.as_mut(),
                };
                if let Some(p) = page {
                    p.receive(reply);
                }
            }
        }
        self.pump(id);
        self.dirty |= self.shown.is_some_and(|s| s.tab == id);
    }

    /// Shows a loading page once it can be drawn with its styles.
    fn promote(&mut self, id: u64) {
        let Some(tab) = self.tabs.get_mut(&id) else { return };
        if !tab.incoming.as_ref().is_some_and(|p| p.is_ready()) {
            return;
        }
        let (Some(mut page), Some(trip)) = (tab.incoming.take(), tab.coming.take()) else { return };
        let old = tab.page.take();
        let load = LoadId(trip.load);
        tab.load = Some(load);
        tab.windows.clear();
        tab.told = Default::default();
        page.update();
        if trip.scroll != (0.0, 0.0) {
            page.scroll_to(trip.scroll.0, trip.scroll.1);
        }
        if let Some(url) = page.icon_url() {
            let request = Request { headers: vec![("Accept".into(), "image/*".into())], ..Default::default() };
            self.env.fetcher.send(Job { load, kind: Kind::Icon, url, request, initiator: None });
        }
        tab.page = Some(page);
        if let Some(p) = old {
            self.leave(p);
        }
        self.say(Say::Shown(id, trip.load));
        self.dirty = true;
    }

    /// Lets a page say good-bye.
    fn leave(&self, mut p: Page) {
        p.leave();
        p.tick();
        self.log(&mut p);
    }
    fn log(&self, p: &mut Page) {
        for (level, text) in p.console.drain(..) {
            if self.logging {
                eprintln!("[{level}] {text}");
            }
        }
    }

    /// Runs what is due in a tab and passes on what its page asks for.
    fn pump(&mut self, id: u64) {
        let Some(tab) = self.tabs.get_mut(&id) else { return };
        for p in tab.page.iter_mut().chain(&mut tab.incoming) {
            p.tick();
            for (level, text) in p.console.drain(..) {
                if self.logging {
                    eprintln!("[{level}] {text}");
                }
            }
        }
        // A page that is about to be left has nothing more to say.
        let mut actions = Vec::new();
        let mut early = false;
        if let Some(p) = tab.newest() {
            actions.append(&mut p.actions);
            // Pages that go elsewhere while loading leave no trace.
            early = !p.is_loaded();
        }
        let changed = tab.page.as_ref().is_some_and(|p| p.needs_update());
        self.tell_scroll(id);
        for a in actions {
            self.pass(id, a, early);
        }
        self.promote(id);
        self.tell_titles(id);
        self.dirty |= changed && self.shown.is_some_and(|s| s.tab == id);
    }

    fn pass(&mut self, id: u64, a: Action, early: bool) {
        let said = match a {
            Action::Navigate { url, request, replace } => {
                let get = request.method.is_empty() || request.method == "GET";
                if get && self.tabs.get_mut(&id).and_then(Tab::newest).is_some_and(|p| p.navigate_within(&url)) {
                    return self.pump(id);
                }
                Say::Navigate(id, At(url), request, replace || early)
            }
            Action::OpenTab(url) => Say::OpenTab(At(url)),
            Action::Popup(w) => {
                if let Some(t) = self.tabs.get_mut(&id) {
                    t.windows.insert(w, Default::default());
                }
                Say::Popup(id, w)
            }
            Action::SetUrl { url, replace, state } => Say::SetUrl(id, At(url), replace, state),
            Action::Go(n) => Say::Go(id, n),
            Action::Reload => Say::Reload(id),
            Action::Close => Say::Close(id),
            Action::Copy(s) => Say::Copy(s),
            Action::Download { url, name } => {
                let load = self.env.new_load();
                self.downloads.push(load);
                let text = format!("Downloading {url}");
                self.env.fetcher.send(Job { load, kind: Kind::Download(name), url, request: Request::default(), initiator: None });
                Say::Status(text)
            }
            Action::Save { url, name, body } => Say::Save(At(url), name, body),
            Action::Fullscreen(on) => Say::Fullscreen(id, on),
        };
        self.say(said);
    }
    fn tell_scroll(&mut self, id: u64) {
        let Some(t) = self.tabs.get_mut(&id) else { return };
        let now = t.page.as_ref().map_or((0.0, 0.0), |p| p.scroll.page);
        if now != t.scroll {
            t.scroll = now;
            self.say(Say::Scroll(id, now));
        }
    }
    /// Says what pages are called now.
    fn tell_titles(&mut self, id: u64) {
        let Some(t) = self.tabs.get_mut(&id) else { return };
        let Some(page) = t.page.as_mut() else { return };
        let mut news = Vec::new();
        let now = (page.title(), page.url.to_string());
        if now != t.told {
            news.push(Say::Title(Place { tab: id, window: None }, now.0.clone(), At(page.url.clone())));
            t.told = now;
        }
        let all: Vec<u32> = t.windows.keys().copied().collect();
        for w in all {
            let place = Place { tab: id, window: Some(w) };
            match page.within(w, |p| (p.title(), p.url.clone(), p.needs_update())) {
                None => {
                    t.windows.remove(&w);
                    news.push(Say::Gone(place));
                }
                Some((title, url, changed)) => {
                    self.dirty |= changed && self.shown == Some(place);
                    let now = (title, url.to_string());
                    if t.windows.get(&w) != Some(&now) {
                        news.push(Say::Title(place, now.0.clone(), At(url)));
                        t.windows.insert(w, now);
                    }
                }
            }
        }
        for n in news {
            self.say(n);
        }
    }

    /// Runs the pages between orders, and returns when they need it again.
    fn prepare(&mut self) -> Option<Instant> {
        // Pages of other tabs go on, but do not draw.
        let on = self.shown.filter(|_| !self.room.look.minimized).map(|p| p.tab);
        let all: Vec<u64> = self.tabs.keys().copied().collect();
        for id in all {
            if let Some(p) = self.tabs.get_mut(&id).and_then(|t| t.page.as_mut()) {
                p.show(on == Some(id));
            }
            self.pump(id);
        }
        self.tabs.values().flat_map(|t| t.page.iter().chain(&t.incoming)).filter_map(|p| p.next_wake()).min()
    }

    // ---- drawing ------------------------------------------------------

    fn draw(&mut self) {
        let (w, h) = self.room.size;
        let Some(place) = self.shown.filter(|_| w > 0 && h > 0) else { return };
        let viewport = self.viewport();
        let mut new = Canvas::new(w as i32, h as i32);
        let painted = self.with(place, |p| {
            p.set_viewport(viewport);
            p.update();
            p.paint(&mut new);
        });
        if painted.is_none() {
            return;
        }
        self.tell_scroll(place.tab);
        if let Some((from, to)) = changed(&self.sent, &new) {
            let row = new.width as usize;
            let bytes = new.pixels[from * row..to * row].as_flattened().to_vec();
            self.say(Say::Lines(place, w, h, from as u32, bytes));
            self.waiting = true;
        }
        self.sent = new;
    }

    // ---- keys ---------------------------------------------------------

    /// Gives a key to the page, and does what is left to do with it.
    /// `shortcut` is the letter pressed with Ctrl.
    fn key(&mut self, event: &Pressed, keys: Modifiers, shortcut: &str, clip: &str) {
        let down = self.with_shown(|p| (p.key_down(&page_key(event, keys), keys), p.is_editing()));
        let Some((false, editing)) = down else { return };
        match shortcut {
            "c" | "x" => {
                let text = self.with_shown(|p| {
                    let t = p.selected_text();
                    if shortcut == "x" && !t.is_empty() {
                        p.cut();
                    }
                    t
                });
                if let Some(t) = text.filter(|t| !t.is_empty()) {
                    self.say(Say::Copy(t));
                }
            }
            "v" => drop(self.with_shown(|p| p.paste(clip))),
            _ if keys.ctrl || keys.alt || editing => {}
            _ => self.scroll_by_key(&event.key, keys.shift),
        }
    }
    fn scroll_by_key(&mut self, key: &str, shift: bool) {
        let page = self.viewport().height * 0.875;
        let by = match key {
            "ArrowDown" => (0.0, 40.0),
            "ArrowUp" => (0.0, -40.0),
            "ArrowRight" => (40.0, 0.0),
            "ArrowLeft" => (-40.0, 0.0),
            "PageDown" => (0.0, page),
            "PageUp" => (0.0, -page),
            " " => (0.0, if shift { -page } else { page }),
            "Home" | "End" => {
                self.with_shown(|p| {
                    let max = p.max_scroll().1;
                    p.scroll_to(0.0, if key == "Home" { 0.0 } else { max });
                });
                return;
            }
            _ => return,
        };
        self.with_shown(|p| p.scroll_by(1.0, 1.0, by.0, by.1));
    }
}

/// The lines that are not as before, if there are any.
pub fn changed(old: &Canvas, new: &Canvas) -> Option<(usize, usize)> {
    let row = new.width as usize;
    let (mut from, mut to) = (0, new.height as usize);
    if (old.width, old.height) == (new.width, new.height) {
        let same = |y: &usize| new.pixels[y * row..(y + 1) * row] == old.pixels[y * row..(y + 1) * row];
        from = (0..to).take_while(same).count();
        to -= (from..to).rev().take_while(same).count();
    }
    (from < to).then_some((from, to))
}

/// An icon at a size that suits the tab strip.
fn small(b: &Bitmap) -> Bitmap {
    let k = b.width.max(b.height).div_ceil(64).max(1);
    if k == 1 {
        return b.clone();
    }
    let (w, h) = ((b.width / k).max(1), (b.height / k).max(1));
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            let mut n = 0;
            for v in y * k..((y + 1) * k).min(b.height) {
                for u in x * k..((x + 1) * k).min(b.width) {
                    let p = b.pixels[(v * b.width + u) as usize];
                    sum.iter_mut().zip(p).for_each(|(s, c)| *s += c as u32);
                    n += 1;
                }
            }
            out.push(sum.map(|s| (s / n.max(1)) as u8));
        }
    }
    bitmap((w, h), out)
}
/// A picture of plain pixels.
pub fn bitmap((width, height): (u32, u32), pixels: Vec<[u8; 4]>) -> Bitmap {
    Bitmap { width, height, size: (width as f32, height as f32), pixels, vector: None, turned: 1, exact: None, wide: None }
}

/// What is on the clipboard as text.
pub fn clip() -> String {
    let text = desk::clip().into_iter().find(|c| c.0.starts_with("text/plain"));
    text.map_or(String::new(), |c| String::from_utf8_lossy(&c.1).into_owned())
}
