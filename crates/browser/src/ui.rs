//! The browser window. Its own controls are HTML, rendered by the same engine
//! as web pages; clicks are recognised by element id.

use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::page::{error_page, Action, Page};
use crate::{parse_location, Options};
use rustium_css::style::Cursor;
use rustium_css::Viewport;
use rustium_layout::FontContext;
use rustium_net::Request;
use rustium_paint::{Bitmap, Canvas, Rect};
use rustium_url::Url;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Theme, Window, WindowId};

pub const ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8";

/// Height of the tab strip and toolbar in CSS pixels.
const CHROME_HEIGHT: f32 = 78.0;
const SCROLLBAR: f32 = 12.0;

struct Entry {
    url: Url,
    scroll: (f32, f32),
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
}

impl Tab {
    fn url(&self) -> Option<&Url> {
        self.history.get(self.index).map(|e| &e.url)
    }
    fn title(&self) -> String {
        let page = self.page.as_ref().filter(|p| !p.title.is_empty()).map(|p| p.title.clone());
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
    fetcher: Fetcher,
    fonts: FontContext,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    chrome: Option<Page>,
    chrome_html: String,
    edit: Option<Edit>,
    status: Option<String>,
    mouse: (f32, f32),
    modifiers: ModifiersState,
    zoom: f32,
    /// Vertical distance from the thumb's top to the pointer while dragging.
    dragging: Option<f32>,
    clipboard: Option<arboard::Clipboard>,
    error: Option<String>,
}

pub fn run(options: Options) -> Result<(), String> {
    let event_loop = EventLoop::<Reply>::with_user_event().build().map_err(|e| e.to_string())?;
    let proxy: EventLoopProxy<Reply> = event_loop.create_proxy();
    let fetcher = Fetcher::new(move |r| drop(proxy.send_event(r)));
    let mut app = App {
        fetcher,
        fonts: FontContext::new(),
        window: None,
        surface: None,
        tabs: Vec::new(),
        active: 0,
        next_id: 1,
        chrome: None,
        chrome_html: String::new(),
        edit: None,
        status: None,
        mouse: (0.0, 0.0),
        modifiers: ModifiersState::empty(),
        zoom: 1.0,
        dragging: None,
        clipboard: None,
        error: None,
        options,
    };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.error.map_or(Ok(()), Err)
}

/// Draws the page's scroll bar over its right edge.
pub fn draw_scrollbar(page: &Page, canvas: &mut Canvas) {
    let v = page.viewport();
    if let Some((track, thumb)) = scrollbar(page) {
        canvas.fill_box(&track, v.scale, [250, 250, 250, 255]);
        canvas.fill_box(&thumb.inset(0.0, 2.0, 0.0, 2.0), v.scale, [193, 193, 193, 255]);
    }
}

/// The track and thumb of the vertical scroll bar, if the page scrolls.
fn scrollbar(page: &Page) -> Option<(Rect, Rect)> {
    let v = page.viewport();
    let max = page.max_scroll().1;
    if max <= 0.5 {
        return None;
    }
    let track = Rect::new(v.width - SCROLLBAR, 0.0, SCROLLBAR, v.height);
    let len = (v.height * v.height / (v.height + max)).max(24.0).min(v.height);
    let top = (v.height - len) * page.scroll.page.1 / max;
    Some((track, Rect::new(track.x0, top, SCROLLBAR, len)))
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

    fn viewport(&self) -> Viewport {
        let (w, h) = self.window_size();
        Viewport {
            width: (w / self.zoom).max(1.0),
            height: ((h - CHROME_HEIGHT) / self.zoom).max(1.0),
            scale: self.scale() * self.zoom,
            dark: self.dark(),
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
        };
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, tab);
        if activate {
            self.active = at;
            self.edit = None;
        }
        match url {
            Some(u) => self.navigate(at, u, Request::default()),
            None => {
                self.navigate(at, Url::parse("about:blank").expect("a valid URL"), Request::default());
                self.start_editing();
            }
        }
    }

    fn close_tab(&mut self, i: usize, event_loop: &ActiveEventLoop) {
        if i >= self.tabs.len() {
            return;
        }
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            return event_loop.exit();
        }
        if self.active > i || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.edit = None;
        self.redraw();
    }

    /// Starts a navigation that adds a history entry.
    fn navigate(&mut self, i: usize, url: Url, request: Request) {
        let tab = &mut self.tabs[i];
        let is_get = request.method.is_empty() || request.method == "GET";
        if is_get && tab.page.as_mut().is_some_and(|p| p.navigate_within(&url)) {
            tab.history.truncate(tab.index + 1);
            tab.history.push(Entry { url, scroll: (0.0, 0.0) });
            tab.index += 1;
            return self.redraw();
        }
        self.remember_scroll(i);
        let tab = &mut self.tabs[i];
        if !tab.history.is_empty() {
            tab.history.truncate(tab.index + 1);
            tab.index += 1;
        }
        tab.history.push(Entry { url: url.clone(), scroll: (0.0, 0.0) });
        self.load(i, url, request);
    }

    fn remember_scroll(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        if let (Some(p), Some(e)) = (&tab.page, tab.history.get_mut(tab.index)) {
            e.scroll = p.scroll.page;
        }
    }

    fn go(&mut self, delta: isize) {
        let i = self.active;
        self.remember_scroll(i);
        let tab = &mut self.tabs[i];
        let Some(index) = tab.index.checked_add_signed(delta).filter(|&n| n < tab.history.len()) else { return };
        tab.index = index;
        let url = tab.history[index].url.clone();
        self.load(i, url, Request::default());
    }

    fn reload(&mut self) {
        let i = self.active;
        self.remember_scroll(i);
        if let Some(url) = self.tabs[i].url().cloned() {
            self.load(i, url, Request::default());
        }
    }

    fn load(&mut self, i: usize, url: Url, mut request: Request) {
        let load = LoadId(self.new_id());
        request.headers.push(("Accept".into(), ACCEPT.into()));
        let tab = &mut self.tabs[i];
        tab.loading = Some(load);
        tab.incoming = None;
        self.edit = None;
        self.fetcher.send(Job { load, kind: Kind::Document, url, request });
        self.redraw();
    }

    fn receive(&mut self, reply: Reply) {
        let viewport = self.viewport();
        let ours = |t: &Tab| t.loading == Some(reply.load) || t.load == reply.load || (t.incoming.is_some() && t.incoming_load == reply.load);
        // Replies for pages that were left are dropped.
        let Some(i) = self.tabs.iter().position(ours) else { return };
        let fetcher = &self.fetcher;
        let tab = &mut self.tabs[i];
        match reply.kind {
            Kind::Document if tab.loading == Some(reply.load) => {
                tab.loading = None;
                let requested = tab.history[tab.index].url.clone();
                let page = match reply.result {
                    Ok(Payload::Response(r)) => {
                        tab.history[tab.index].url = r.url.clone();
                        Page::new(reply.load, &r, viewport, fetcher)
                    }
                    Ok(_) => return,
                    Err(e) => {
                        let html = error_page(&requested, &e);
                        Page::from_html(reply.load, &requested, &html, viewport, fetcher)
                    }
                };
                tab.incoming = Some(page);
                tab.incoming_load = reply.load;
            }
            Kind::Icon => {
                if let Ok(Payload::Image(b)) = reply.result {
                    tab.icon = Some(b);
                    self.chrome_html.clear();
                }
            }
            _ => {
                let page = match &mut tab.incoming {
                    Some(p) if tab.incoming_load == reply.load => Some(p),
                    _ => tab.page.as_mut(),
                };
                if let Some(p) = page {
                    p.receive(reply, fetcher);
                }
            }
        }
        self.promote(i);
        if i == self.active {
            self.redraw();
        }
    }

    /// Shows a loading page once it can be drawn with its styles.
    fn promote(&mut self, i: usize) {
        let tab = &mut self.tabs[i];
        if !tab.incoming.as_ref().is_some_and(Page::is_ready) {
            return;
        }
        let Some(mut page) = tab.incoming.take() else { return };
        tab.load = tab.incoming_load;
        tab.icon = None;
        page.update(&mut self.fonts, &self.fetcher);
        let entry = &tab.history[tab.index];
        if entry.scroll != (0.0, 0.0) {
            page.scroll_to(entry.scroll.0, entry.scroll.1);
        }
        if let Some(url) = page.icon_url() {
            let request = Request { headers: vec![("Accept".into(), "image/*".into())], ..Default::default() };
            self.fetcher.send(Job { load: tab.load, kind: Kind::Icon, url, request });
        }
        tab.page = Some(page);
        self.status = None;
        self.redraw();
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::None => self.redraw(),
            Action::Navigate(url, request) => self.navigate(self.active, url, request),
            Action::OpenTab(url) => {
                self.open_tab(Some(url), false);
                self.redraw();
            }
        }
    }

    // ---- browser controls ---------------------------------------------

    fn start_editing(&mut self) {
        let url = self.tabs[self.active].url().filter(|u| u.scheme != "about").map(|u| u.to_string());
        let text: Vec<char> = url.unwrap_or_default().chars().collect();
        self.edit = Some(Edit { caret: text.len(), all_selected: !text.is_empty(), text });
        if let Some(p) = &mut self.tabs[self.active].page {
            p.blur();
        }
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
            self.navigate(self.active, u, Request::default());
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
        let viewport = Viewport { width: w.max(1.0), height: CHROME_HEIGHT, scale: self.scale(), dark: self.dark() };
        let html = self.build_chrome();
        if self.chrome.is_none() || html != self.chrome_html {
            let url = Url::parse("about:chrome").expect("a valid URL");
            let mut page = Page::from_html(LoadId(0), &url, &html, viewport, &self.fetcher);
            for t in &self.tabs {
                if let Some(b) = &t.icon {
                    page.add_image(&format!("icon:{}", t.id), b.clone());
                }
            }
            self.chrome = Some(page);
            self.chrome_html = html;
        }
        let (x, y) = self.mouse;
        if let Some(c) = &mut self.chrome {
            c.set_viewport(viewport);
            c.update(&mut self.fonts, &self.fetcher);
            c.hover(x, if y < CHROME_HEIGHT { y } else { -1.0 }, &mut self.fonts);
            c.update(&mut self.fonts, &self.fetcher);
        }
        if let Some(w) = &self.window {
            w.set_title(&format!("{} - Rustium", self.tabs[self.active].title()));
        }
    }

    fn click_chrome(&mut self, middle: bool, event_loop: &ActiveEventLoop) {
        let (x, y) = self.mouse;
        let id = self.chrome.as_mut().and_then(|c| c.id_at(x, y, &mut self.fonts)).unwrap_or_default();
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
            "back" => self.go(-1),
            "forward" => self.go(1),
            "reload" if self.tabs[self.active].is_loading() => {
                let t = &mut self.tabs[self.active];
                (t.loading, t.incoming) = (None, None);
            }
            "reload" => self.reload(),
            "omni" => match &mut self.edit {
                Some(e) => e.all_selected = false,
                None => self.start_editing(),
            },
            _ => {}
        }
        self.redraw();
    }

    // ---- drawing ------------------------------------------------------

    fn draw(&mut self) -> Result<(), String> {
        let Some(window) = self.window.clone() else { return Ok(()) };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return Ok(()) };
        self.update_chrome();
        let viewport = self.viewport();
        let top = (CHROME_HEIGHT * self.scale()).round() as i32;
        let mut content = Canvas::new(w.get() as i32, (h.get() as i32 - top).max(1));
        if let Some(p) = &mut self.tabs[self.active].page {
            p.set_viewport(viewport);
            p.update(&mut self.fonts, &self.fetcher);
            p.paint(&mut content, &mut self.fonts);
            draw_scrollbar(p, &mut content);
        } else {
            content.pixels.fill([255; 4]);
        }
        if let Some(s) = self.status.clone() {
            self.draw_status(&s, &mut content);
        }
        let mut bar = Canvas::new(w.get() as i32, top.max(1));
        if let Some(c) = &mut self.chrome {
            c.paint(&mut bar, &mut self.fonts);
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
        let v = Viewport { width, height: 20.0, scale, dark: false };
        let url = Url::parse("about:status").expect("a valid URL");
        let mut p = Page::from_html(LoadId(0), &url, &html, v, &self.fetcher);
        p.update(&mut self.fonts, &self.fetcher);
        let (w, h) = ((width * scale) as i32, (20.0 * scale) as i32);
        let mut c = Canvas::new(w, h);
        p.paint(&mut c, &mut self.fonts);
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
        (y >= CHROME_HEIGHT).then(|| (x / self.zoom, (y - CHROME_HEIGHT) / self.zoom))
    }

    fn pointer_moved(&mut self) {
        if let Some(grab) = self.dragging {
            let y = (self.mouse.1 - CHROME_HEIGHT) / self.zoom;
            if let Some(p) = &mut self.tabs[self.active].page {
                if let Some((track, thumb)) = scrollbar(p) {
                    let room = (track.h() - thumb.h()).max(1.0);
                    let at = (y - grab) / room * p.max_scroll().1;
                    p.scroll_to(p.scroll.page.0, at);
                }
            }
            return self.redraw();
        }
        let mut icon = CursorIcon::Default;
        let mut status = None;
        if let Some((x, y)) = self.page_mouse() {
            if let Some(p) = &mut self.tabs[self.active].page {
                let (cursor, link) = p.hover(x, y, &mut self.fonts);
                icon = match cursor {
                    Cursor::Pointer => CursorIcon::Pointer,
                    Cursor::Text => CursorIcon::Text,
                    Cursor::Move => CursorIcon::Move,
                    Cursor::NotAllowed => CursorIcon::NotAllowed,
                    Cursor::Wait => CursorIcon::Wait,
                    Cursor::Crosshair => CursorIcon::Crosshair,
                    Cursor::Grab => CursorIcon::Grab,
                    _ => CursorIcon::Default,
                };
                status = link;
                if p.needs_update() {
                    self.redraw();
                }
            }
        } else {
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
            MouseButton::Back => return self.go(-1),
            MouseButton::Forward => return self.go(1),
            MouseButton::Left | MouseButton::Middle => {}
            _ => return,
        }
        let middle = button == MouseButton::Middle;
        let Some((x, y)) = self.page_mouse() else { return self.click_chrome(middle, event_loop) };
        self.edit = None;
        let new_tab = middle || self.modifiers.control_key();
        let Some(p) = &mut self.tabs[self.active].page else { return self.redraw() };
        if let Some((_, thumb)) = scrollbar(p).filter(|(track, _)| track.contains(x, y)) {
            let inside = thumb.contains(x, y);
            self.dragging = Some(if inside { y - thumb.y0 } else { thumb.h() / 2.0 });
            return self.pointer_moved();
        }
        p.press(true);
        let action = p.click(x, y, new_tab, &mut self.fonts);
        self.act(action);
    }

    fn scroll(&mut self, dx: f32, dy: f32) {
        let (x, y) = self.page_mouse().unwrap_or((1.0, 1.0));
        if let Some(p) = &mut self.tabs[self.active].page {
            p.scroll_by(x, y, dx, dy, &mut self.fonts);
        }
        self.redraw();
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(0.25, 5.0);
        self.redraw();
    }

    fn paste(&mut self) -> String {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut().and_then(|c| c.get_text().ok()).unwrap_or_default()
    }

    fn key(&mut self, key: &Key, text: Option<&str>, event_loop: &ActiveEventLoop) {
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
                    match c.to_lowercase().as_str() {
                        "t" => self.open_tab(None, true),
                        "w" => self.close_tab(self.active, event_loop),
                        "l" => self.start_editing(),
                        "r" => self.reload(),
                        "=" | "+" => self.set_zoom(self.zoom * 1.1),
                        "-" => self.set_zoom(self.zoom / 1.1),
                        "0" => self.set_zoom(1.0),
                        "a" => {
                            if let Some(e) = &mut self.edit {
                                e.all_selected = true;
                            }
                        }
                        "c" => {
                            let copied = self.edit.as_ref().filter(|e| e.all_selected).map(|e| e.text.iter().collect::<String>());
                            if let Some(t) = copied {
                                self.paste();
                                if let Some(c) = &mut self.clipboard {
                                    let _ = c.set_text(t);
                                }
                            }
                        }
                        "v" => {
                            let t = self.paste();
                            self.insert(t.trim());
                        }
                        _ => {}
                    }
                    return self.redraw();
                }
                _ => {}
            }
        }
        if alt {
            match key {
                Key::Named(NamedKey::ArrowLeft) => return self.go(-1),
                Key::Named(NamedKey::ArrowRight) => return self.go(1),
                _ => {}
            }
        }
        if *key == Key::Named(NamedKey::F5) {
            return self.reload();
        }
        if self.edit.is_some() {
            self.key_in_address_bar(key, text);
            return self.redraw();
        }
        let v = self.viewport();
        let Some(p) = &mut self.tabs[self.active].page else { return };
        if p.has_focus() {
            match key {
                Key::Named(NamedKey::Enter) => {
                    let a = p.enter();
                    return self.act(a);
                }
                Key::Named(NamedKey::Backspace) => p.backspace(),
                Key::Named(NamedKey::Escape) => p.blur(),
                _ => p.type_text(text.unwrap_or("")),
            }
            return self.redraw();
        }
        let page_step = v.height * 0.875;
        let max = p.max_scroll().1;
        match key {
            Key::Named(NamedKey::ArrowDown) => self.scroll(0.0, 40.0),
            Key::Named(NamedKey::ArrowUp) => self.scroll(0.0, -40.0),
            Key::Named(NamedKey::ArrowRight) => self.scroll(40.0, 0.0),
            Key::Named(NamedKey::ArrowLeft) => self.scroll(-40.0, 0.0),
            Key::Named(NamedKey::PageDown) => self.scroll(0.0, page_step),
            Key::Named(NamedKey::PageUp) => self.scroll(0.0, -page_step),
            Key::Named(NamedKey::Space) => self.scroll(0.0, if shift { -page_step } else { page_step }),
            Key::Named(NamedKey::Home) => p.scroll_to(0.0, 0.0),
            Key::Named(NamedKey::End) => p.scroll_to(0.0, max),
            _ => return,
        }
        self.redraw();
    }

    /// Inserts text into the address bar or the focused field.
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
        } else if let Some(p) = &mut self.tabs[self.active].page {
            p.type_text(text);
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

impl ApplicationHandler<Reply> for App {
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
            WindowEvent::MouseInput { state: ElementState::Released, .. } => {
                self.dragging = None;
                if let Some(p) = &mut self.tabs[self.active].page {
                    p.press(false);
                    if p.needs_update() {
                        self.redraw();
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 100.0, y * 100.0),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / self.scale(), p.y as f32 / self.scale()),
                };
                if self.modifiers.control_key() {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else if self.modifiers.shift_key() {
                    self.scroll(-dy, -dx);
                } else {
                    self.scroll(-dx, -dy);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event.logical_key, event.text.as_deref(), event_loop);
            }
            _ => {}
        }
    }
}
