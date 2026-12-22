//! Pages as the browser sees them.

use crate::core::{Core, Env, Task};
use crate::fetcher::{Kind, LoadId, Reply};
use crate::interact::{self, Key, Modifiers};
use crate::{js, script};
use rustium_css::style::Cursor;
use rustium_css::Viewport;
use rustium_html::Step;
use rustium_js::vm::Vm;
use rustium_net::{decode_html, mime_essence, Response};
use rustium_url::Url;
use std::ops::{Deref, DerefMut};
use std::time::Instant;

/// A document that is loading or shown.
pub struct Page {
    inner: Inner,
}

enum Inner {
    /// One without scripts, for the browser's own interface.
    Plain(Box<Core>),
    /// One that belongs to the world of its scripts.
    Web(Box<Vm>),
}

impl Deref for Page {
    type Target = Core;
    fn deref(&self) -> &Core {
        match &self.inner {
            Inner::Plain(c) => c,
            Inner::Web(vm) => js::core_ref(vm),
        }
    }
}
impl DerefMut for Page {
    fn deref_mut(&mut self) -> &mut Core {
        match &mut self.inner {
            Inner::Plain(c) => c,
            Inner::Web(vm) => js::core(vm),
        }
    }
}

impl Page {
    /// Starts to show a response. What scripts there are run in `tick`.
    pub fn new(load: LoadId, r: &Response, viewport: Viewport, env: &Env) -> Page {
        Page::web(load, &r.url, &to_html(r), viewport, env)
    }
    pub fn web(load: LoadId, url: &Url, html: &str, viewport: Viewport, env: &Env) -> Page {
        let core = Core::new(load, url, html, env.scripting.get(), viewport, env);
        let mut vm = Box::new(Vm::new());
        // Threads that run pages have large stacks.
        vm.set_stack_size(100 << 20);
        vm.host = Some(Box::new(core));
        js::install(&mut vm);
        Page { inner: Inner::Web(vm) }
    }
    /// A complete page of the browser's own interface.
    pub fn plain(url: &Url, html: &str, viewport: Viewport, env: &Env) -> Page {
        let mut core = Box::new(Core::new(LoadId(0), url, html, false, viewport, env));
        while matches!(core.parse(), Some(Step::Script(_))) {}
        core.tasks.clear();
        Page { inner: Inner::Plain(core) }
    }

    fn vm(&mut self) -> Option<&mut Vm> {
        match &mut self.inner {
            Inner::Plain(_) => None,
            Inner::Web(vm) => {
                js::enter(vm);
                Some(vm)
            }
        }
    }

    pub fn receive(&mut self, reply: Reply) {
        let Some(vm) = self.vm() else { return self.deref_mut().receive(reply) };
        js::js(vm).scripts.hurry = true;
        match reply.kind {
            Kind::Fetch(id) => js::fetched(vm, id, reply.result),
            Kind::Script(id) => script::received(vm, id, reply.result),
            _ => js::core(vm).receive(reply),
        }
    }

    /// Does what is due: parsing, scripts, events, timers and animation.
    pub fn tick(&mut self) {
        if let Some(vm) = self.vm() {
            js::tick(vm);
        }
    }
    /// When `tick` has something to do next.
    pub fn next_wake(&self) -> Option<Instant> {
        match &self.inner {
            Inner::Plain(_) => None,
            Inner::Web(vm) => js::next_wake(js::core_ref(vm)),
        }
    }
    /// Whether the `load` event is over.
    pub fn is_loaded(&self) -> bool {
        self.js.scripts.is_complete()
    }
    /// Whether the page has loaded and nothing will happen for a while.
    pub fn is_settled(&self, within_ms: f64) -> bool {
        self.is_idle() && self.js.scripts.is_complete() && !self.js.scripts.hurry && !js::is_busy(self, within_ms)
    }

    pub fn set_viewport(&mut self, v: Viewport) {
        let old = self.viewport();
        self.deref_mut().set_viewport(v);
        if (old.width, old.height) != (v.width, v.height) && matches!(self.inner, Inner::Web(_)) {
            self.tasks.push_back(Task::Event { target: None, kind: "resize", bubbles: false });
        }
    }

    /// Goes to a URL that differs only in its fragment. Returns false if it
    /// is another document.
    pub fn navigate_within(&mut self, url: &Url) -> bool {
        let core = self.deref_mut();
        if url.fragment.is_none() || url.without_fragment() != core.url.without_fragment() {
            return false;
        }
        let url = url.clone();
        if let Some(vm) = self.vm() {
            js::go_to(vm, url, false);
        }
        true
    }
    /// Goes to a history entry that belongs to this document.
    pub fn restore(&mut self, url: &Url, state: u32) {
        if let Some(vm) = self.vm() {
            js::restore(vm, url, state);
        }
    }
    /// The user is about to leave the page.
    pub fn leave(&mut self) {
        let Some(vm) = self.vm() else { return };
        for kind in ["pagehide", "unload"] {
            js::fire_simple(vm, js::Target::Window, kind, false, false);
            js::checkpoint(vm);
        }
    }

    // ---- input --------------------------------------------------------

    /// Moves the pointer. Gives the cursor and the address of a link.
    pub fn mouse_move(&mut self, x: f32, y: f32, keys: Modifiers) -> (Cursor, Option<String>) {
        self.update();
        let r = self.hover(x, y);
        if let Some(vm) = self.vm() {
            interact::mouse_move(vm, Some((x, y)), keys);
        }
        r
    }
    pub fn mouse_leave(&mut self) {
        self.hover(-1.0, -1.0);
        if let Some(vm) = self.vm() {
            interact::mouse_move(vm, None, Modifiers::default());
        }
    }
    pub fn mouse_down(&mut self, x: f32, y: f32, button: i32, keys: Modifiers) {
        if let Some(vm) = self.vm() {
            interact::mouse_down(vm, x, y, button, keys);
        }
    }
    /// Releases a button, which may click something.
    pub fn mouse_up(&mut self, x: f32, y: f32, button: i32, keys: Modifiers) {
        if let Some(vm) = self.vm() {
            interact::mouse_up(vm, x, y, button, keys);
        }
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, keys: Modifiers) {
        let go = self.vm().is_none_or(|vm| interact::wheel(vm, x, y, dx, dy, keys));
        if go {
            self.scroll_by(x, y, dx, dy);
        }
    }
    /// Presses a key. Returns true if the page made use of it.
    pub fn key_down(&mut self, k: &Key, keys: Modifiers) -> bool {
        self.vm().is_some_and(|vm| interact::key_down(vm, k, keys))
    }
    pub fn key_up(&mut self, k: &Key, keys: Modifiers) {
        if let Some(vm) = self.vm() {
            interact::key_up(vm, k, keys);
        }
    }
    pub fn paste(&mut self, text: &str) {
        if let Some(vm) = self.vm() {
            interact::type_text(vm, text, "insertFromPaste");
        }
    }
    /// Cuts the selected text of a field.
    pub fn cut(&mut self) {
        if let Some(vm) = self.vm() {
            interact::type_text(vm, "", "deleteByCut");
        }
    }
    /// The text that would be copied.
    pub fn selected_text(&mut self) -> String {
        if let Some(t) = self.selected_field_text() {
            return t;
        }
        let Some(vm) = self.vm() else { return String::new() };
        match js::hosted(vm, "selectedText", &[]) {
            Ok(t) => vm.text(t).to_string(),
            Err(_) => String::new(),
        }
    }
    pub fn blur(&mut self) {
        if let Some(vm) = self.vm() {
            interact::set_focus(vm, None);
        }
    }

    /// Runs a script as if it were in the page, and describes the result.
    pub fn evaluate(&mut self, code: &str) -> Result<String, String> {
        let Some(vm) = self.vm() else { return Err("no scripts here".into()) };
        let r = match vm.run_script(code, "console") {
            Ok(v @ rustium_js::heap::Value::Str(_)) => Ok(vm.text(v).to_string()),
            Ok(v) => Ok(vm.describe(v)),
            Err(e) => Err(vm.error_text(e)),
        };
        js::checkpoint(vm);
        r
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// Produces the HTML shown for a response, wrapping anything that is not HTML.
fn to_html(r: &Response) -> String {
    let start = &r.body[..r.body.len().min(512)];
    let mime = mime_essence(r.content_type());
    let looks_like_html = || String::from_utf8_lossy(start).trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']).starts_with('<');
    let url = escape(&r.url.to_string());
    match mime.as_str() {
        "text/html" | "application/xhtml+xml" => decode_html(&r.body, r.content_type()),
        "" if looks_like_html() => decode_html(&r.body, ""),
        m if m.starts_with("image/") => format!(
            "<!doctype html><title>{url}</title><body style=\"margin:0;min-height:100vh;display:grid;place-items:center;background:#0e0e0e\">\
             <img src=\"{url}\" style=\"max-width:100%;max-height:100vh\">"
        ),
        m if m.starts_with("text/") || m.is_empty() || m.contains("json") || m.contains("javascript") || m.contains("xml") => {
            let text = escape(&decode_html(&r.body, r.content_type()));
            format!("<!doctype html><title>{url}</title><pre style=\"white-space:pre-wrap;overflow-wrap:anywhere\">\n{text}</pre>")
        }
        m => message_page("This file can't be displayed", &format!("Files of type {} are not supported yet.", escape(m))),
    }
}

/// A plain page with a heading and an explanation.
pub fn message_page(title: &str, detail: &str) -> String {
    format!(
        "<!doctype html><title>{title}</title><style>body{{font:16px system-ui;color:#3c4043;max-width:560px;margin:15vh auto;padding:0 20px}}\
         h1{{font-size:24px;font-weight:500;color:#202124}}p{{line-height:1.6}}</style><h1>{title}</h1><p>{detail}</p>"
    )
}

pub fn error_page(url: &Url, error: &str) -> String {
    let host = url.host_str();
    let what = if host.is_empty() { escape(&url.to_string()) } else { format!("<b>{}</b>", escape(&host)) };
    message_page("This page can't be reached", &format!("{what} could not be loaded: {}.", escape(error)))
}

