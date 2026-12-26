//! The browser window. Its own controls are HTML, rendered by the same engine
//! as web pages; clicks are recognised by element id.

use rustium_engine::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use rustium_engine::{error_page, Action, Env, Key as PageKey, Modifiers, Page, Shared};
use crate::{parse_location, Options};
use rustium_css::style::Cursor;
use rustium_css::Viewport;
use rustium_net::{CacheMode, Request};
use rustium_paint::{Bitmap, Canvas};
use rustium_url::Url;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, Theme, Window, WindowId};

pub const ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8";

/// Height of the tab strip and toolbar in CSS pixels.
const CHROME_HEIGHT: f32 = 78.0;

struct Entry {
    url: Url,
    scroll: (f32, f32),
    /// The step in the history of the page itself.
    state: u32,
    /// The document that the entry was made for, once there is one.
    document: Option<LoadId>,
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
    page: Option<Page>,
    /// The page being loaded, shown once its style sheets have arrived.
    incoming: Option<Page>,
    /// The current load, until its document arrives.
    loading: Option<LoadId>,
    /// Loads whose replies belong to this tab.
    load: LoadId,
    incoming_load: LoadId,
    icon: Option<Bitmap>,
    /// The page that led to the one being loaded.
    referrer: Option<Url>,
    /// The tab whose page has opened this one as a window, and its number
    /// there. That page also has what is shown here.
    popup: Option<(u64, u32)>,
    /// The title of such a window.
    caption: String,
}

impl Tab {
    /// The page that scripts act for: the one loading, or else the one shown.
    fn newest(&mut self) -> Option<&mut Page> {
        self.incoming.as_mut().or(self.page.as_mut())
    }
    fn newest_scroll(&self) -> (f32, f32) {
        self.incoming.as_ref().or(self.page.as_ref()).map_or((0.0, 0.0), |p| p.scroll.page)
    }
    fn url(&self) -> Option<&Url> {
        self.history.get(self.index).map(|e| &e.url)
    }
    fn title(&self) -> String {
        if self.popup.is_some() && !self.caption.is_empty() {
            return self.caption.clone();
        }
        let page = self.page.as_ref().filter(|p| !p.title().is_empty()).map(|p| p.title());
        page.or_else(|| self.url().filter(|u| u.scheme != "about").map(|u| u.to_string()))
            .unwrap_or_else(|| "New Tab".into())
    }
    fn is_loading(&self) -> bool {
        self.loading.is_some() || self.incoming.is_some()
    }
}

/// Text being edited in the address bar.
struct Edit {
    text: Vec<char>,
    caret: usize,
    all_selected: bool,
}

struct App {
    options: Options,
    env: Env,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    chrome: Option<Page>,
    chrome_html: String,
    edit: Option<Edit>,
    status: Option<String>,
    downloads: Vec<LoadId>,
    mouse: (f32, f32),
    modifiers: ModifiersState,
    zoom: f32,
    clipboard: Option<arboard::Clipboard>,
    /// Tabs whose pages asked to be closed.
    closing: Vec<u64>,
    /// Whether the pointer was over the page.
    over_page: bool,
    /// The tab that has the whole screen.
    fullscreen: Option<u64>,
    error: Option<String>,
}

pub fn run(options: Options) -> Result<(), String> {
    let event_loop = EventLoop::<Reply>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy: EventLoopProxy<Reply> = event_loop.create_proxy();
    let fetcher = Fetcher::new(move |r| drop(proxy.send_event(r)));
    let env = Shared::new(fetcher);
    env.scripting.set(options.scripting);
    env.popups.set(false);
    rustium_engine::ask_with(crate::dialogs::show);
    let mut app = App {
        env,
        window: None,
        surface: None,
        tabs: Vec::new(),
        active: 0,
        next_id: 1,
        chrome: None,
        chrome_html: String::new(),
        edit: None,
        status: None,
        downloads: Vec::new(),
        mouse: (0.0, 0.0),
        modifiers: ModifiersState::empty(),
        zoom: 1.0,
        clipboard: None,
        closing: Vec::new(),
        over_page: false,
        fullscreen: None,
        error: None,
        options,
    };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.error.map_or(Ok(()), Err)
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

const BACK: &str = "<svg viewBox='0 0 16 16'><path d='M14 8H2M8 2 2 8l6 6'/></svg>";
const FORWARD: &str = "<svg viewBox='0 0 16 16'><path d='M2 8h12M8 2l6 6-6 6'/></svg>";
const RELOAD: &str = "<svg viewBox='0 0 16 16'><path d='M13.7 8a5.7 5.7 0 1 1-1.7-4l2 2M14 2v4h-4'/></svg>";
const CROSS: &str = "<svg viewBox='0 0 16 16'><path d='M2 2l12 12M14 2 2 14'/></svg>";
const PLUS: &str = "<svg viewBox='0 0 16 16'><path d='M8 1v14M1 8h14'/></svg>";

impl App {
    fn scale(&self) -> f32 {
        self.options.scale.unwrap_or_else(|| self.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32))
    }

    fn dark(&self) -> bool {
        self.options.dark || self.window.as_ref().and_then(|w| w.theme()) == Some(Theme::Dark)
    }

    /// Window size in CSS pixels at normal zoom.
    fn window_size(&self) -> (f32, f32) {
        let s = self.window.as_ref().map(|w| w.inner_size()).unwrap_or_default();
        (s.width as f32 / self.scale(), s.height as f32 / self.scale())
    }

    /// How much of the window is for the browser's own controls.
    fn bar(&self) -> f32 {
        if self.fullscreen.is_some() { 0.0 } else { CHROME_HEIGHT }
    }
    /// Gives a tab the whole screen, or ends that.
    fn set_fullscreen(&mut self, tab: Option<u64>) {
        if self.fullscreen == tab {
            return;
        }
        self.fullscreen = tab;
        if let Some(w) = &self.window {
            w.set_fullscreen(tab.map(|_| Fullscreen::Borderless(None)));
        }
        self.redraw();
    }

    fn viewport(&self) -> Viewport {
        let (w, h) = self.window_size();
        let monitor = self.window.as_ref().and_then(|w| w.current_monitor()).map(|m| m.size());
        let scale = self.scale().max(0.1);
        Viewport {
            screen: monitor.map_or((0.0, 0.0), |s| (s.width as f32 / scale, s.height as f32 / scale)),
            width: (w / self.zoom).max(1.0),
            height: ((h - self.bar()) / self.zoom).max(1.0),
            scale: self.scale() * self.zoom,
            dark: self.dark(),
            ..Default::default()
        }
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // ---- tabs and navigation ------------------------------------------

    /// Does something with what a tab shows.
    fn with_page<R>(&mut self, i: usize, f: impl FnOnce(&mut Page) -> R) -> Option<R> {
        match self.tabs[i].popup {
            None => self.tabs[i].page.as_mut().map(f),
            Some((owner, window)) => self.tabs.iter_mut().find(|t| t.id == owner)?.page.as_mut()?.within(window, f),
        }
    }
    /// Asks something of a window that a page has opened. Returns whether the
    /// tab is one.
    fn ask_popup(&mut self, i: usize, action: Action) -> bool {
        let is = self.tabs[i].popup.is_some();
        if is {
            self.with_page(i, |p| p.actions.push(action));
            self.pump(i);
        }
        is
    }
    /// Gives tabs whose window belongs to a page that is gone one of their own.
    fn release_popups(&mut self, owner: u64) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].popup.is_some_and(|p| p.0 == owner) {
                self.tabs[i].popup = None;
                let url = self.tabs[i].url().cloned();
                if let Some(url) = url {
                    self.load(i, url, Request::default());
                }
            }
        }
    }
    /// Notes what has become of the windows of a page.
    fn sync_popups(&mut self, owner: u64) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].popup.is_none_or(|p| p.0 != owner) {
                continue;
            }
            let now = self.with_page(i, |p| (p.title(), p.url.clone(), p.needs_update()));
            let tab = &mut self.tabs[i];
            match now {
                None => self.closing.push(tab.id),
                Some((title, url, changed)) => {
                    let new = tab.caption != title || tab.history[0].url.to_string() != url.to_string();
                    (tab.caption, tab.history[0].url) = (title, url);
                    if new || changed && i == self.active {
                        self.redraw();
                    }
                }
            }
        }
    }

    fn open_popup(&mut self, i: usize, window: u32) {
        let id = self.new_id();
        let owner = self.tabs[i].id;
        let load = LoadId(self.new_id());
        let url = Url::parse("about:blank").expect("a valid URL");
        self.tabs.insert(i + 1, Tab {
            id,
            history: vec![Entry::new(url)],
            index: 0,
            page: None,
            incoming: None,
            loading: None,
            load,
            incoming_load: load,
            icon: None,
            referrer: None,
            popup: Some((owner, window)),
            caption: String::new(),
        });
        if self.active >= i {
            self.active = i + 1;
            self.edit = None;
        }
    }

    fn open_tab(&mut self, url: Option<Url>, activate: bool) {
        let id = self.new_id();
        let load = LoadId(self.new_id());
        let tab = Tab {
            id,
            history: Vec::new(),
            index: 0,
            page: None,
            incoming: None,
            loading: None,
            load,
            incoming_load: load,
            icon: None,
            referrer: None,
            popup: None,
            caption: String::new(),
        };
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, tab);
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

    fn close_tab(&mut self, i: usize, event_loop: &ActiveEventLoop) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs[i].popup.is_some() {
            self.with_page(i, |p| p.actions.push(Action::Close));
        }
        let gone = self.tabs.remove(i);
        if self.tabs.is_empty() {
            return event_loop.exit();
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

    /// Starts a navigation that adds a history entry, or replaces the current.
    fn navigate(&mut self, i: usize, url: Url, request: Request, replace: bool) {
        if self.tabs[i].popup.is_some() {
            self.ask_popup(i, Action::Navigate { url, request, replace });
            return;
        }
        self.remember_scroll(i);
        let tab = &mut self.tabs[i];
        let is_get = request.method.is_empty() || request.method == "GET";
        // The page itself says how that changes the history.
        if is_get && tab.newest().is_some_and(|p| p.navigate_within(&url)) {
            self.pump(i);
            return self.redraw();
        }
        self.enter(i, Entry::new(url.clone()), replace);
        self.load(i, url, request);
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
        if let (Some(p), Some(e)) = (&tab.page, tab.history.get_mut(tab.index)) {
            e.scroll = p.scroll.page;
        }
    }

    fn go(&mut self, i: usize, delta: isize) {
        if self.ask_popup(i, Action::Go(delta as i32)) {
            return;
        }
        self.remember_scroll(i);
        let tab = &mut self.tabs[i];
        let Some(index) = tab.index.checked_add_signed(delta).filter(|&n| n < tab.history.len()) else { return };
        tab.index = index;
        let entry = &tab.history[index];
        let (url, step, scroll) = (entry.url.clone(), entry.state, entry.scroll);
        // Entries of the document that is shown only change its state.
        if entry.document.is_some() && entry.document == Some(tab.load) && !tab.is_loading() {
            if let Some(p) = &mut tab.page {
                p.restore(step);
                p.update();
                p.scroll_to(scroll.0, scroll.1);
            }
            self.edit = None;
            return self.redraw();
        }
        self.load(i, url, Request::default());
    }

    fn reload(&mut self, i: usize) {
        if self.ask_popup(i, Action::Reload) {
            return;
        }
        self.remember_scroll(i);
        if let Some(url) = self.tabs[i].url().cloned() {
            self.load(i, url, Request { cache: CacheMode::NoCache, ..Default::default() });
        }
    }

    fn load(&mut self, i: usize, url: Url, mut request: Request) {
        let load = LoadId(self.new_id());
        request.headers.push(("Accept".into(), ACCEPT.into()));
        let tab = &mut self.tabs[i];
        tab.loading = Some(load);
        tab.incoming = None;
        tab.referrer = request.referrer.clone();
        self.edit = None;
        self.env.fetcher.send(Job { load, kind: Kind::Document, url, request, initiator: None });
        self.redraw();
    }

    /// Keeps a file for the user, and says where it is.
    fn save(&mut self, url: &Url, name: &str, body: &[u8]) {
        let from_web = matches!(url.scheme.as_str(), "http" | "https");
        self.status = Some(match crate::downloads::save(&crate::downloads::folder(), name, body, from_web) {
            Ok(path) => format!("Saved as {}", path.display()),
            Err(e) => format!("Could not save {name}: {e}"),
        });
        self.redraw();
    }
    /// A navigation turned out to be a download, so that the page stays.
    fn stay(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        let Some(page) = &tab.page else { return };
        let (url, load) = (page.url.clone(), tab.load);
        if tab.index > 0 && tab.history[tab.index - 1].document == Some(load) {
            tab.history.remove(tab.index);
            tab.index -= 1;
        } else {
            (tab.history[tab.index].url, tab.history[tab.index].document) = (url, Some(load));
        }
    }

    fn receive(&mut self, reply: Reply) {
        if let Some(k) = self.downloads.iter().position(|&l| l == reply.load) {
            self.downloads.remove(k);
            match (reply.kind, reply.result) {
                (Kind::Download(name), Ok(Payload::Response(r))) => {
                    let known = rustium_engine::attachment(&r);
                    let name = if name.is_empty() { known.unwrap_or_else(|| r.url.pathname().rsplit('/').next().unwrap_or("").to_string()) } else { name };
                    self.save(&r.url, &name, &r.body);
                }
                (_, Err(e)) => {
                    self.status = Some(format!("Download failed: {e}"));
                    self.redraw();
                }
                _ => {}
            }
            return;
        }
        let viewport = self.viewport();
        let ours = |t: &Tab| {
            t.loading == Some(reply.load) || t.page.iter().chain(&t.incoming).any(|p| p.expects(reply.load))
        };
        // Replies for pages that were left are dropped.
        let Some(i) = self.tabs.iter().position(ours) else { return };
        let env = self.env.clone();
        let tab = &mut self.tabs[i];
        match reply.kind {
            Kind::Document if tab.loading == Some(reply.load) => {
                tab.loading = None;
                if let Ok(Payload::Response(r)) = &reply.result {
                    if let Some(name) = rustium_engine::attachment(r).filter(|_| tab.page.is_some()) {
                        let (url, body) = (r.url.clone(), r.body.clone());
                        self.stay(i);
                        return self.save(&url, &name, &body);
                    }
                }
                let requested = tab.history[tab.index].url.clone();
                let mut page = match reply.result {
                    Ok(Payload::Response(r)) => {
                        tab.history[tab.index].url = r.url.clone();
                        Page::new(reply.load, &r, viewport, &env)
                    }
                    Ok(_) => return,
                    Err(e) => {
                        let html = error_page(&requested, &e);
                        Page::web(reply.load, &requested, &html, viewport, &env)
                    }
                };
                if let Some(r) = &tab.referrer {
                    page.set_referrer(&r.to_string());
                }
                page.set_history(tab.index);
                (tab.history[tab.index].document, tab.history[tab.index].state) = (Some(reply.load), 0);
                tab.incoming = Some(page);
                tab.incoming_load = reply.load;
            }
            Kind::Icon => {
                if let Ok(Payload::Image(b, _)) = reply.result {
                    tab.icon = Some(b);
                    self.chrome_html.clear();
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
        self.pump(i);
        if i == self.active {
            self.redraw();
        }
    }

    /// Shows a loading page once it can be drawn with its styles.
    fn promote(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        if !tab.incoming.as_ref().is_some_and(|p| p.is_ready()) {
            return;
        }
        let Some(mut page) = tab.incoming.take() else { return };
        let mut left = None;
        if let Some(mut old) = tab.page.take() {
            old.leave();
            left = Some(tab.id);
        }
        tab.load = tab.incoming_load;
        tab.icon = None;
        page.update();
        let entry = &tab.history[tab.index];
        if entry.scroll != (0.0, 0.0) {
            page.scroll_to(entry.scroll.0, entry.scroll.1);
        }
        if let Some(url) = page.icon_url() {
            let request = Request { headers: vec![("Accept".into(), "image/*".into())], ..Default::default() };
            self.env.fetcher.send(Job { load: tab.load, kind: Kind::Icon, url, request, initiator: None });
        }
        tab.page = Some(page);
        self.status = None;
        if let Some(id) = left {
            self.release_popups(id);
        }
        self.redraw();
    }

    /// Runs what is due in a tab and does what its page asks for.
    fn pump(&mut self, i: usize) {
        if let Some((owner, _)) = self.tabs[i].popup {
            if let Some(o) = self.tabs.iter().position(|t| t.id == owner) {
                self.pump(o);
            }
            return;
        }
        let tab = &mut self.tabs[i];
        let mut actions = Vec::new();
        for p in tab.page.iter_mut().chain(&mut tab.incoming) {
            p.tick();
            for (level, text) in p.console.drain(..) {
                if self.options.logging {
                    eprintln!("[{level}] {text}");
                }
            }
        }
        // A page that is about to be left has nothing more to say.
        if let Some(p) = tab.newest() {
            actions.append(&mut p.actions);
        }
        let changed = tab.page.as_ref().is_some_and(|p| p.needs_update());
        let id = tab.id;
        for a in actions {
            let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
            self.act(i, a);
        }
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        self.promote(i);
        self.sync_popups(id);
        if changed && i == self.active {
            self.redraw();
        }
    }

    fn act(&mut self, i: usize, action: Action) {
        match action {
            Action::Navigate { url, request, replace } => {
                // Pages that go elsewhere while loading leave no trace.
                let early = self.tabs[i].newest().is_some_and(|p| !p.is_loaded());
                self.navigate(i, url, request, replace || early);
            }
            Action::OpenTab(url) => self.open_tab(Some(url), false),
            Action::Popup(window) => self.open_popup(i, window),
            Action::SetUrl { url, replace, state } => {
                self.remember_scroll(i);
                let tab = &self.tabs[i];
                let document = tab.history.get(tab.index).and_then(|e| e.document);
                let scroll = tab.newest_scroll();
                self.enter(i, Entry { url, scroll, state, document }, replace);
            }
            Action::Close => {
                if self.tabs[i].history.len() < 2 {
                    self.closing.push(self.tabs[i].id);
                }
            }
            Action::Copy(s) => self.copy(s),
            Action::Fullscreen(on) => {
                let id = self.tabs[i].id;
                // A window asks through the page that opened it.
                let shown = &self.tabs[self.active];
                let is = shown.id == id || shown.popup.is_some_and(|p| p.0 == id);
                if on && is {
                    self.set_fullscreen(Some(shown.id));
                } else if !on {
                    self.set_fullscreen(None);
                }
            }
            Action::Download { url, name } => {
                let load = LoadId(self.new_id());
                self.downloads.push(load);
                self.status = Some(format!("Downloading {url}"));
                self.env.fetcher.send(Job { load, kind: Kind::Download(name), url, request: Request::default(), initiator: None });
            }
            Action::Save { url, name, body } => self.save(&url, &name, &body),
            Action::Go(n) => self.go(i, n as isize),
            Action::Reload => self.reload(i),
        }
        self.redraw();
    }

    // ---- browser controls ---------------------------------------------

    fn start_editing(&mut self) {
        let url = self.tabs[self.active].url().filter(|u| u.scheme != "about").map(|u| u.to_string());
        let text: Vec<char> = url.unwrap_or_default().chars().collect();
        self.edit = Some(Edit { caret: text.len(), all_selected: !text.is_empty(), text });
        self.with_page(self.active, |p| p.blur());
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
            self.navigate(self.active, u, Request::default(), false);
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
        if let Some(w) = &self.window {
            w.set_title(&format!("{} - Rustium", self.tabs[self.active].title()));
        }
    }

    fn click_chrome(&mut self, middle: bool, event_loop: &ActiveEventLoop) {
        let (x, y) = self.mouse;
        let id = self.chrome.as_mut().and_then(|c| c.id_at(x, y)).unwrap_or_default();
        let index = |s: &str| s.parse::<usize>().unwrap_or(usize::MAX);
        if let Some(i) = id.strip_prefix("close:") {
            return self.close_tab(index(i), event_loop);
        }
        if let Some(i) = id.strip_prefix("tab:").map(index).filter(|&i| i < self.tabs.len()) {
            if middle {
                return self.close_tab(i, event_loop);
            }
            self.active = i;
            self.edit = None;
            return self.redraw();
        }
        match id.as_str() {
            "newtab" => self.open_tab(None, true),
            "back" => self.go(self.active, -1),
            "forward" => self.go(self.active, 1),
            "reload" if self.tabs[self.active].is_loading() => {
                let t = &mut self.tabs[self.active];
                (t.loading, t.incoming) = (None, None);
            }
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

    fn modifiers(&self) -> Modifiers {
        let m = self.modifiers;
        Modifiers { ctrl: m.control_key(), shift: m.shift_key(), alt: m.alt_key(), meta: m.super_key() }
    }

    fn draw(&mut self) -> Result<(), String> {
        if self.fullscreen.is_some_and(|t| t != self.tabs[self.active].id) {
            self.set_fullscreen(None);
        }
        let Some(window) = self.window.clone() else { return Ok(()) };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return Ok(()) };
        self.update_chrome();
        let viewport = self.viewport();
        let top = (self.bar() * self.scale()).round() as i32;
        let mut content = Canvas::new(w.get() as i32, (h.get() as i32 - top).max(1));
        let painted = self.with_page(self.active, |p| {
            p.set_viewport(viewport);
            p.update();
            p.paint(&mut content);
        });
        if painted.is_none() {
            content.pixels.fill([255; 4]);
        }
        if let Some(s) = self.status.clone() {
            self.draw_status(&s, &mut content);
        }
        let mut bar = Canvas::new(w.get() as i32, top);
        if let Some(c) = self.chrome.as_mut().filter(|_| top > 0) {
            c.paint(&mut bar);
        }
        let Some(surface) = &mut self.surface else { return Ok(()) };
        surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut buffer = surface.buffer_mut().map_err(|e| e.to_string())?;
        for (d, s) in buffer.iter_mut().zip(bar.pixels.iter().chain(&content.pixels)) {
            *d = u32::from_be_bytes([0, s[0], s[1], s[2]]);
        }
        window.pre_present_notify();
        buffer.present().map_err(|e| e.to_string())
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

    fn pointer_moved(&mut self) {
        let keys = self.modifiers();
        let mut icon = CursorIcon::Default;
        let mut status = None;
        if let Some((x, y)) = self.page_mouse() {
            if let Some((cursor, link)) = self.with_page(self.active, |p| p.mouse_move(x, y, keys)) {
                self.over_page = true;
                icon = match cursor {
                    Cursor::Auto => CursorIcon::Default,
                    c => c.keyword().parse().unwrap_or(CursorIcon::Default),
                };
                status = link;
                self.pump(self.active);
            }
        } else {
            if std::mem::take(&mut self.over_page) {
                self.with_page(self.active, |p| p.mouse_leave());
            }
            self.redraw();
        }
        if status != self.status {
            self.status = status;
            self.redraw();
        }
        if let Some(w) = &self.window {
            w.set_cursor(icon);
        }
    }

    fn pressed(&mut self, button: MouseButton, event_loop: &ActiveEventLoop) {
        match button {
            MouseButton::Back => return self.go(self.active, -1),
            MouseButton::Forward => return self.go(self.active, 1),
            _ => {}
        }
        let Some(number) = button_number(button) else { return };
        let middle = button == MouseButton::Middle;
        let Some((x, y)) = self.page_mouse() else {
            if button != MouseButton::Right {
                self.click_chrome(middle, event_loop);
            }
            return;
        };
        self.edit = None;
        let keys = self.modifiers();
        self.with_page(self.active, |p| p.mouse_down(x, y, number, keys));
        self.pump(self.active);
        self.redraw();
    }

    fn released(&mut self, button: MouseButton) {
        let keys = self.modifiers();
        let (x, y) = (self.mouse.0 / self.zoom, (self.mouse.1 - self.bar()) / self.zoom);
        let Some(n) = button_number(button) else { return };
        self.with_page(self.active, |p| p.mouse_up(x, y, n, keys));
        self.pump(self.active);
        self.redraw();
    }

    fn wheel(&mut self, dx: f32, dy: f32) {
        let Some((x, y)) = self.page_mouse() else { return };
        let keys = self.modifiers();
        self.with_page(self.active, |p| p.wheel(x, y, dx, dy, keys));
        self.pump(self.active);
        self.redraw();
    }

    fn scroll(&mut self, dx: f32, dy: f32) {
        let (x, y) = self.page_mouse().unwrap_or((1.0, 1.0));
        self.with_page(self.active, |p| p.scroll_by(x, y, dx, dy));
        self.redraw();
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(0.25, 5.0);
        self.redraw();
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }
    fn copy(&mut self, text: String) {
        if let Some(c) = self.clipboard().filter(|_| !text.is_empty()) {
            let _ = c.set_text(text);
        }
    }
    fn paste(&mut self) -> String {
        self.clipboard().and_then(|c| c.get_text().ok()).unwrap_or_default()
    }

    fn key(&mut self, event: &KeyEvent, event_loop: &ActiveEventLoop) {
        let (key, text) = (&event.logical_key, event.text.as_deref());
        let (ctrl, shift, alt) =
            (self.modifiers.control_key(), self.modifiers.shift_key(), self.modifiers.alt_key());
        if ctrl && !alt {
            let n = self.tabs.len();
            match key {
                Key::Named(NamedKey::Tab) => {
                    self.active = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                    self.edit = None;
                    return self.redraw();
                }
                Key::Character(c) => {
                    let editing = self.edit.is_some();
                    match c.to_lowercase().as_str() {
                        "t" => self.open_tab(None, true),
                        "w" => return self.close_tab(self.active, event_loop),
                        "l" => self.start_editing(),
                        "r" => self.reload(self.active),
                        "=" | "+" => self.set_zoom(self.zoom * 1.1),
                        "-" => self.set_zoom(self.zoom / 1.1),
                        "0" => self.set_zoom(1.0),
                        "a" if editing => self.edit.iter_mut().for_each(|e| e.all_selected = true),
                        "c" if editing => {
                            if let Some(e) = self.edit.as_ref().filter(|e| e.all_selected) {
                                self.copy(e.text.iter().collect());
                            }
                        }
                        "v" if editing => {
                            let t = self.paste();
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
                Key::Named(NamedKey::ArrowLeft) => return self.go(self.active, -1),
                Key::Named(NamedKey::ArrowRight) => return self.go(self.active, 1),
                _ => {}
            }
        }
        if self.fullscreen.is_some() && matches!(key, Key::Named(NamedKey::Escape | NamedKey::F11)) {
            self.with_page(self.active, |p| p.end_fullscreen());
            self.pump(self.active);
            return self.set_fullscreen(None);
        }
        if *key == Key::Named(NamedKey::F5) {
            return self.reload(self.active);
        }
        if self.edit.is_some() {
            self.key_in_address_bar(key, text);
            return self.redraw();
        }
        self.key_in_page(event, "");
    }

    /// Gives a key to the page, and does what is left to do with it.
    /// `shortcut` is the letter pressed with Ctrl.
    fn key_in_page(&mut self, event: &KeyEvent, shortcut: &str) {
        let keys = self.modifiers();
        let i = self.active;
        let down = self.with_page(i, |p| (p.key_down(&page_key(event, keys), keys), p.is_editing()));
        let Some((used, editing)) = down else { return };
        if !used {
            match shortcut {
                "c" | "x" => {
                    let t = self.with_page(i, |p| {
                        let t = p.selected_text();
                        if shortcut == "x" && !t.is_empty() {
                            p.cut();
                        }
                        t
                    });
                    self.copy(t.unwrap_or_default());
                }
                "v" => {
                    let t = self.paste();
                    self.with_page(i, |p| p.paste(&t));
                }
                _ if keys.ctrl || keys.alt || editing => {}
                _ => self.scroll_by_key(&event.logical_key, keys.shift),
            }
        }
        self.pump(i);
        self.redraw();
    }

    fn scroll_by_key(&mut self, key: &Key, shift: bool) {
        let page_step = self.viewport().height * 0.875;
        let Some(max) = self.with_page(self.active, |p| p.max_scroll().1) else { return };
        match key {
            Key::Named(NamedKey::ArrowDown) => self.scroll(0.0, 40.0),
            Key::Named(NamedKey::ArrowUp) => self.scroll(0.0, -40.0),
            Key::Named(NamedKey::ArrowRight) => self.scroll(40.0, 0.0),
            Key::Named(NamedKey::ArrowLeft) => self.scroll(-40.0, 0.0),
            Key::Named(NamedKey::PageDown) => self.scroll(0.0, page_step),
            Key::Named(NamedKey::PageUp) => self.scroll(0.0, -page_step),
            Key::Named(NamedKey::Space) => self.scroll(0.0, if shift { -page_step } else { page_step }),
            Key::Named(NamedKey::Home) => drop(self.with_page(self.active, |p| p.scroll_to(0.0, 0.0))),
            Key::Named(NamedKey::End) => drop(self.with_page(self.active, |p| p.scroll_to(0.0, max))),
            _ => {}
        }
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

    fn key_in_address_bar(&mut self, key: &Key, text: Option<&str>) {
        let Some(e) = &mut self.edit else { return };
        let all = std::mem::take(&mut e.all_selected);
        match key {
            Key::Named(NamedKey::Enter) => self.commit_edit(),
            Key::Named(NamedKey::Escape) => self.edit = None,
            Key::Named(NamedKey::Backspace | NamedKey::Delete) if all => {
                e.text.clear();
                e.caret = 0;
            }
            Key::Named(NamedKey::Backspace) if e.caret > 0 => {
                e.caret -= 1;
                e.text.remove(e.caret);
            }
            Key::Named(NamedKey::Delete) if e.caret < e.text.len() => drop(e.text.remove(e.caret)),
            Key::Named(NamedKey::ArrowLeft) => e.caret = if all { 0 } else { e.caret.saturating_sub(1) },
            Key::Named(NamedKey::ArrowRight) => e.caret = (e.caret + 1).min(e.text.len()),
            Key::Named(NamedKey::Home) => e.caret = 0,
            Key::Named(NamedKey::End) => e.caret = e.text.len(),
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
fn button_number(b: MouseButton) -> Option<i32> {
    match b {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        _ => None,
    }
}

/// A key with the names that the web has for it.
fn page_key(e: &KeyEvent, keys: Modifiers) -> PageKey {
    let key = match &e.logical_key {
        Key::Named(NamedKey::Space) => " ".to_string(),
        Key::Named(NamedKey::Super) => "Meta".to_string(),
        Key::Named(n) => format!("{n:?}"),
        Key::Character(c) => c.to_string(),
        Key::Dead(_) => "Dead".to_string(),
        Key::Unidentified(_) => "Unidentified".to_string(),
    };
    let code = match e.physical_key {
        PhysicalKey::Code(KeyCode::SuperLeft) => "MetaLeft".to_string(),
        PhysicalKey::Code(KeyCode::SuperRight) => "MetaRight".to_string(),
        PhysicalKey::Code(c) => format!("{c:?}"),
        PhysicalKey::Unidentified(_) => String::new(),
    };
    let text = e.text.as_ref().filter(|t| (!keys.ctrl || keys.alt) && !t.chars().any(char::is_control));
    PageKey { key, code, text: text.map(|t| t.to_string()), repeat: e.repeat }
}

impl ApplicationHandler<Reply> for App {
    /// Runs the pages between events, and sleeps until they need it again.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Pages of other tabs go on, but do not draw.
        let seen = self.window.as_ref().is_none_or(|w| w.is_minimized() != Some(true));
        let on = self.tabs.get(self.active).map(|t| t.popup.map_or(t.id, |p| p.0));
        for t in &mut self.tabs {
            let shown = seen && on == Some(t.id);
            t.page.iter_mut().for_each(|p| p.show(shown));
        }
        for i in 0..self.tabs.len() {
            if i < self.tabs.len() {
                self.pump(i);
            }
        }
        for id in std::mem::take(&mut self.closing) {
            if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                self.close_tab(i, event_loop);
            }
        }
        let wake = self.tabs.iter().flat_map(|t| t.page.iter().chain(&t.incoming)).filter_map(|p| p.next_wake()).min();
        event_loop.set_control_flow(match wake {
            // Input goes first even if a page always has something to do.
            Some(w) => ControlFlow::WaitUntil(w.max(Instant::now() + Duration::from_millis(1))),
            None => ControlFlow::Wait,
        });
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (w, h) = self.options.size.unwrap_or((1280.0, 800.0));
        let attributes = Window::default_attributes().with_title("Rustium").with_inner_size(LogicalSize::new(w, h));
        let opened = event_loop.create_window(attributes).map_err(|e| e.to_string()).and_then(|w| {
            let w = Rc::new(w);
            let context = softbuffer::Context::new(w.clone()).map_err(|e| e.to_string())?;
            let surface = softbuffer::Surface::new(&context, w.clone()).map_err(|e| e.to_string())?;
            Ok((w, surface))
        });
        match opened {
            Ok((w, s)) => (self.window, self.surface) = (Some(w), Some(s)),
            Err(e) => {
                self.error = Some(format!("cannot open a window: {e}"));
                return event_loop.exit();
            }
        }
        let urls = std::mem::take(&mut self.options.urls);
        if urls.is_empty() {
            self.open_tab(None, true);
        }
        for (i, u) in urls.into_iter().enumerate() {
            self.open_tab(Some(u), i == 0);
        }
        self.redraw();
    }

    fn user_event(&mut self, _: &ActiveEventLoop, reply: Reply) {
        self.receive(reply);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if self.tabs.is_empty() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                let start = Instant::now();
                if let Err(e) = self.draw() {
                    eprintln!("rustium: drawing failed: {e}");
                }
                if std::env::var_os("RUSTIUM_TIMING").is_some() {
                    eprintln!("frame: {:.1} ms", start.elapsed().as_secs_f32() * 1000.0);
                }
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::ThemeChanged(_) => self.redraw(),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let k = self.scale();
                self.mouse = (position.x as f32 / k, position.y as f32 / k);
                self.pointer_moved();
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => self.pressed(button, event_loop),
            WindowEvent::MouseInput { state: ElementState::Released, button, .. } => self.released(button),
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 100.0, y * 100.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / self.scale(), p.y as f32 / self.scale()),
                };
                if self.modifiers.control_key() {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else if self.modifiers.shift_key() {
                    self.wheel(-dy, -dx);
                } else {
                    self.wheel(-dx, -dy);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => self.key(&event, event_loop),
            WindowEvent::KeyboardInput { event, .. } => {
                let keys = self.modifiers();
                if self.edit.is_none() {
                    self.with_page(self.active, |p| p.key_up(&page_key(&event, keys), keys));
                }
            }
            _ => {}
        }
    }
}
