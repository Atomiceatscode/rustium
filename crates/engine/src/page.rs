//! Pages as the browser sees them.

use crate::core::{is_xml, Core, Env, Markup, Task};
use crate::fetcher::{Kind, LoadId, Payload, Reply};
use crate::interact::{self, Key, Modifiers};
use crate::policy::Rules;
use crate::{js, script};
use rustium_css::style::Cursor;
use rustium_css::Viewport;
use rustium_html::Step;
use rustium_js::vm::Vm;
use rustium_paint::Canvas;
use crate::encoding::decode_html;
use rustium_net::{decode_xml, mime_essence, Response};
use rustium_url::Url;
use std::ops::{Deref, DerefMut};
use std::time::Instant;

/// A document that is loading or shown.
pub struct Page {
    inner: Inner,
    /// When to give back memory next, once the page has loaded.
    rest: Option<std::time::Instant>,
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
        let mut p = Page::with(load, &r.url, &to_markup(r, None), viewport, env);
        p.status = r.status;
        p
    }
    pub fn web(load: LoadId, url: &Url, html: &str, viewport: Viewport, env: &Env) -> Page {
        Page::with(load, url, &Markup::html(html), viewport, env)
    }
    fn with(load: LoadId, url: &Url, html: &Markup, viewport: Viewport, env: &Env) -> Page {
        let core = Core::new(load, url, html, env.scripting.get(), viewport, env);
        let mut vm = js::new_vm();
        // Threads that run pages have large stacks.
        vm.set_stack_size(100 << 20);
        vm.can_block = false;
        let deliver = core.env.fetcher.deliver();
        vm.wake = Some(std::sync::Arc::new(move || deliver(Reply { load, kind: crate::fetcher::Kind::Wake, result: Err(String::new()) })));
        let mut core = core;
        core.seat = crate::service::arrive(&core, "window", "top-level", None, None);
        vm.host = Some(Box::new(core));
        js::install(&mut vm);
        Page { rest: None, inner: Inner::Web(vm) }
    }
    /// A complete page of the browser's own interface.
    pub fn plain(url: &Url, html: &str, viewport: Viewport, env: &Env) -> Page {
        let mut core = Box::new(Core::new(LoadId(0), url, &Markup::html(html), false, viewport, env));
        while matches!(core.parse(), Some(Step::Script(_))) {}
        core.tasks.clear();
        Page { rest: None, inner: Inner::Plain(core) }
    }

    /// A document inside an image, which can neither run scripts nor load
    /// anything.
    pub(crate) fn picture(r: &Response, viewport: Viewport, env: &Env, net: &crate::fetcher::Offline) -> Page {
        let mut core = Box::new(Core::new(LoadId(0), &r.url, &to_markup(r, None), false, viewport, env));
        while matches!(core.parse(), Some(Step::Script(_))) {}
        core.tasks.clear();
        let mut p = Page { rest: None, inner: Inner::Plain(core) };
        // Sheets and pictures may ask for more.
        for _ in 0..4 {
            p.update();
            let all = net.answers();
            if all.is_empty() {
                break;
            }
            all.into_iter().for_each(|r| p.receive(r));
        }
        p
    }

    fn vm(&mut self) -> Option<&mut Vm> {
        match &mut self.inner {
            Inner::Plain(_) => None,
            Inner::Web(vm) => {
                // Nothing that ran before still holds on to values.
                vm.release(0);
                js::enter(vm);
                Some(vm)
            }
        }
    }

    pub fn receive(&mut self, reply: Reply) {
        let Some(vm) = self.vm() else { return self.deref_mut().receive(reply) };
        let mark = vm.mark();
        if js::core(vm).frames.is_empty() {
            deliver(vm, reply);
        } else if let Some(r) = js::frames::receive(vm, reply) {
            deliver(vm, r);
        }
        vm.release(mark);
    }

    /// Does what is due: parsing, scripts, events, timers and animation.
    pub fn tick(&mut self) {
        if let Some(vm) = self.vm() {
            let mark = vm.mark();
            js::tick(vm);
            js::frames::tick(vm);
            vm.release(mark);
            js::reclaim::reclaim(vm);
            self.rest();
            return;
        }
        let now = self.js.timers.now();
        if now - self.motion.now >= crate::motion::FRAME - 1.0 {
            self.sample();
            self.step_images(now);
            self.step_animations(now);
            self.motion.tick(now);
            self.motion.notes.clear();
            self.motion.events.clear();
        }
    }
    /// Gives back what was only needed to load the page, and now and then what
    /// its scripts are done with.
    fn rest(&mut self) {
        use std::time::{Duration, Instant};
        if !self.is_loaded() {
            self.rest = None;
            return;
        }
        let now = Instant::now();
        let due = *self.rest.get_or_insert(now + Duration::from_millis(1200));
        let Some(vm) = self.vm().filter(|vm| now >= due && !vm.is_running()) else { return };
        if vm.heap.rest() {
            let shown = std::env::var_os("RUSTIUM_HEAP").is_some();
            if shown {
                eprintln!("before rest: {}", vm.heap.stats());
            }
            vm.collect_garbage();
            js::tidy();
            if shown {
                eprintln!("after {:.0} ms: {}", now.elapsed().as_secs_f64() * 1e3, vm.heap.stats());
            }
        }
        self.rest = Some(now + Duration::from_secs(20));
    }
    /// Images move even if nothing is painted, so that pictures of the page
    /// show them at the right time.
    pub fn move_unwatched(&mut self) {
        self.res.unwatched = true;
    }
    /// Whether a reply is for this page or a frame in it.
    pub fn expects(&self, load: LoadId) -> bool {
        self.load == load || matches!(&self.inner, Inner::Web(vm) if js::frames::expects(vm, load))
    }

    /// Brings styles and layout of the page and its frames up to date.
    pub fn update(&mut self) {
        match self.framed() {
            Some(vm) => js::frames::update(vm),
            None => {
                self.deref_mut().update();
                self.settle_timelines();
            }
        }
    }
    /// The same, unless style sheets are on their way without which nothing of
    /// the page is shown.
    pub fn update_shown(&mut self) {
        if !self.awaits_looks() || self.js.timers.now() > js::window::LOOKS {
            self.update();
        }
    }
    pub fn needs_update(&self) -> bool {
        let frames = match &self.inner {
            Inner::Plain(_) => Vec::new(),
            Inner::Web(vm) => js::frames::cores_shown(vm),
        };
        self.deref().needs_update() || frames.iter().any(|c| c.needs_update())
    }
    pub fn paint(&mut self, canvas: &mut Canvas) {
        if let Some(vm) = self.framed() {
            js::frames::paint(vm);
        }
        self.deref_mut().paint(canvas);
    }
    pub fn is_idle(&self) -> bool {
        self.deref().is_idle() && self.frames().iter().all(|c| c.is_idle())
    }
    fn frames(&self) -> Vec<&Core> {
        match &self.inner {
            Inner::Plain(_) => Vec::new(),
            Inner::Web(vm) => js::frames::cores(vm),
        }
    }
    /// The world of the scripts, if there are frames in it.
    fn framed(&mut self) -> Option<&mut Vm> {
        if self.frames.is_empty() {
            return None;
        }
        self.vm()
    }
    /// When `tick` has something to do next.
    pub fn next_wake(&self) -> Option<Instant> {
        match &self.inner {
            Inner::Plain(c) => js::next_wake(c),
            Inner::Web(vm) => {
                let all = js::frames::cores(vm).into_iter().chain([js::core_ref(vm)]);
                all.filter_map(js::next_wake).chain(vm.next_wait()).min()
            }
        }
    }
    /// Whether something outside may still have a say, like a worker.
    pub fn is_listening(&self) -> bool {
        let open = |c: &Core| c.js.asked || !c.js.workers.is_empty() || !c.js.sockets.is_empty() || !c.js.carriers.is_empty() || c.calls.is_busy() || c.gpu.is_busy();
        open(self) || self.frames().into_iter().any(open)
    }
    /// Whether the `load` event is over.
    pub fn is_loaded(&self) -> bool {
        self.js.scripts.is_complete()
    }
    /// Whether the page has loaded and nothing will happen for a while.
    pub fn is_settled(&self, within_ms: f64) -> bool {
        let quiet = |c: &Core| c.js.scripts.is_complete() && !c.js.scripts.hurry && !js::is_busy(c, within_ms);
        let loading = matches!(&self.inner, Inner::Web(vm) if js::frames::is_loading(vm));
        self.is_idle() && !loading && quiet(self) && self.frames().into_iter().all(quiet)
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
    /// Goes to a step in the history of this document and its frames.
    pub fn restore(&mut self, step: u32) {
        if let Some(vm) = self.vm() {
            js::frames::travel(vm, step as usize);
        }
    }
    /// Does that relative to the current one.
    pub fn restore_by(&mut self, delta: i32) {
        if let Some(vm) = self.vm() {
            js::frames::travel_by(vm, delta);
        }
    }
    /// How many entries there are in the history before this page.
    pub fn set_history(&mut self, before: usize) {
        self.frames.before = before as u32;
    }
    /// Opens a window for an address, without a connection to this page.
    pub fn open(&mut self, url: Url) {
        if let Some(vm) = self.vm() {
            js::frames::open_alone(vm, url);
        }
    }
    /// Ends what fills the screen because the user wants that.
    pub fn end_fullscreen(&mut self) {
        if let Some(vm) = self.vm() {
            if let Err(e) = js::hosted(vm, "endFullscreen", &[]) {
                js::report(vm, e);
            }
            js::checkpoint(vm);
        }
    }
    /// The windows that the page has opened.
    pub fn windows(&self) -> Vec<u32> {
        match &self.inner {
            Inner::Plain(_) => Vec::new(),
            Inner::Web(vm) => js::frames::windows(vm),
        }
    }
    /// Does something with a window that the page has opened as if that were
    /// the page. `None` if it is closed.
    pub fn within<R>(&mut self, window: u32, f: impl FnOnce(&mut Page) -> R) -> Option<R> {
        let Inner::Web(vm) = &mut self.inner else { return None };
        let before = js::frames::select(vm, window)?;
        let r = f(self);
        if let Inner::Web(vm) = &mut self.inner {
            js::frames::deselect(vm, before);
        }
        Some(r)
    }
    /// Tells the page whether the user can see it. While they cannot, it draws
    /// no frames.
    pub fn show(&mut self, shown: bool) {
        let Some(vm) = self.vm() else { return };
        if js::js(vm).scripts.hidden != shown {
            return;
        }
        js::frames::each(vm, |vm| {
            js::js(vm).scripts.hidden = !shown;
            let page = js::core(vm).doc.page;
            js::fire_simple(vm, js::Target::Node(page), "visibilitychange", true, false);
            js::checkpoint(vm);
        });
    }
    /// The user is about to leave the page.
    pub fn leave(&mut self) {
        let Some(vm) = self.vm() else { return };
        js::frames::each(vm, |vm| {
            for kind in ["pagehide", "unload"] {
                js::fire_simple(vm, js::Target::Window, kind, false, false);
            }
        });
        for kind in ["pagehide", "visibilitychange", "unload"] {
            let target = if kind == "visibilitychange" { js::Target::Node(js::core(vm).doc.page) } else { js::Target::Window };
            js::js(vm).scripts.hidden |= kind == "visibilitychange";
            js::fire_simple(vm, target, kind, kind == "visibilitychange", false);
            js::checkpoint(vm);
        }
    }

    // ---- input --------------------------------------------------------

    /// Moves the pointer. Gives the cursor and the address of a link.
    pub fn mouse_move(&mut self, x: f32, y: f32, keys: Modifiers) -> (Cursor, Option<String>) {
        js::vitals::at_input(|| self.mouse_moved(x, y, keys))
    }
    fn mouse_moved(&mut self, x: f32, y: f32, keys: Modifiers) -> (Cursor, Option<String>) {
        self.update();
        let held = if let Some(vm) = self.framed() {
            let (ctx, x, y) = js::frames::pressed_at(vm, x, y);
            js::frames::enter_context(vm, ctx, |vm| js::core(vm).drag_bar(x, y))
        } else {
            self.drag_bar(x, y)
        };
        if held {
            return (Cursor::Default, None);
        }
        if let Some(vm) = self.framed() {
            let (ctx, ix, iy) = js::frames::at(vm, x, y);
            let top = js::frames::top(vm);
            if let Some(old) = js::frames::pointer_over(vm, ctx) {
                js::frames::enter_context(vm, old, |vm| {
                    if old != top {
                        js::core(vm).hover(-1.0, -1.0);
                    }
                    interact::mouse_move(vm, (old == top).then_some((x, y)), keys);
                });
            }
            return js::frames::enter_context(vm, ctx, |vm| {
                let r = js::core(vm).hover(ix, iy);
                js::vitals::timed(vm, |vm| interact::mouse_move(vm, Some((ix, iy)), keys));
                r
            });
        }
        let r = self.hover(x, y);
        if let Some(vm) = self.vm() {
            js::vitals::timed(vm, |vm| interact::mouse_move(vm, Some((x, y)), keys));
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
            let (ctx, x, y) = js::frames::at(vm, x, y);
            if !js::core(vm).frames.is_empty() {
                js::frames::press(vm, ctx);
            }
            js::frames::activate(vm, ctx);
            js::frames::enter_context(vm, ctx, |vm| {
                if button != 0 || !js::core(vm).grab_bar(x, y) {
                    js::vitals::at_input(|| js::vitals::timed(vm, |vm| interact::mouse_down(vm, x, y, button, keys)));
                }
            });
            js::frames::carry_out(vm);
        } else if button == 0 {
            self.grab_bar(x, y);
        }
    }
    /// Releases a button, which may click something.
    pub fn mouse_up(&mut self, x: f32, y: f32, button: i32, keys: Modifiers) {
        if let Some(vm) = self.vm() {
            let (ctx, x, y) = js::frames::pressed_at(vm, x, y);
            js::frames::enter_context(vm, ctx, |vm| {
                if js::core(vm).grabbed.take().is_none() {
                    js::vitals::at_input(|| js::vitals::timed(vm, |vm| interact::mouse_up(vm, x, y, button, keys)));
                }
            });
            js::frames::carry_out(vm);
        } else {
            self.grabbed = None;
        }
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, keys: Modifiers) {
        if let Some(vm) = self.framed() {
            let (ctx, ix, iy) = js::frames::at(vm, x, y);
            if ctx != js::frames::top(vm) {
                let done = js::frames::enter_context(vm, ctx, |vm| {
                    if !interact::wheel(vm, ix, iy, dx, dy, keys) {
                        return true;
                    }
                    let core = js::core(vm);
                    let before = core.generation;
                    core.scroll_by(ix, iy, dx, dy);
                    core.generation != before
                });
                if done {
                    return;
                }
            }
        }
        let go = self.vm().is_none_or(|vm| interact::wheel(vm, x, y, dx, dy, keys));
        if go {
            self.scroll_by(x, y, dx, dy);
        }
    }
    /// Presses a key. Returns true if the page made use of it.
    pub fn key_down(&mut self, k: &Key, keys: Modifiers) -> bool {
        if !matches!(k.key.as_str(), "Escape" | "Shift" | "Control" | "Alt" | "Meta" | "CapsLock") {
            if let Some(vm) = self.vm() {
                let ctx = js::frames::focused(vm);
                js::frames::activate(vm, ctx);
            }
        }
        js::vitals::at_input(|| self.at_focus(|vm| js::vitals::timed(vm, |vm| interact::key_down(vm, k, keys))).unwrap_or(false))
    }
    pub fn key_up(&mut self, k: &Key, keys: Modifiers) {
        js::vitals::at_input(|| self.at_focus(|vm| js::vitals::timed(vm, |vm| interact::key_up(vm, k, keys))));
    }
    pub fn paste(&mut self, text: &str) {
        self.at_focus(|vm| interact::type_text(vm, text, "insertFromPaste"));
    }
    /// Cuts the selected text of a field.
    pub fn cut(&mut self) {
        self.at_focus(|vm| interact::type_text(vm, "", "deleteByCut"));
    }
    /// The text that would be copied.
    pub fn selected_text(&mut self) -> String {
        let text = self.at_focus(|vm| {
            if let Some(t) = js::core(vm).selected_field_text() {
                return t;
            }
            match js::hosted(vm, "selectedText", &[]) {
                Ok(t) => vm.text(t).to_string(),
                Err(_) => String::new(),
            }
        });
        text.unwrap_or_default()
    }
    pub fn blur(&mut self) {
        self.at_focus(|vm| interact::set_focus(vm, None));
    }
    /// Does something in the document that has the focus.
    fn at_focus<R>(&mut self, f: impl FnOnce(&mut Vm) -> R) -> Option<R> {
        let vm = self.vm()?;
        let ctx = js::frames::focused(vm);
        let r = js::frames::enter_context(vm, ctx, f);
        js::frames::carry_out(vm);
        Some(r)
    }

    /// Forgets all cookies.
    pub fn clear_cookies(&mut self) {
        self.env.fetcher.client.clear_cookies();
    }
    /// Has the user agree to something (`granted`), or not (`denied`), in all
    /// documents.
    pub fn set_consent(&mut self, what: &str, state: &str) {
        let Some(vm) = self.vm() else { return };
        let set = |vm: &mut Vm| {
            let args = [what, state].map(|s| {
                let s = vm.new_str(s);
                vm.keep(s);
                s
            });
            js::frames::told(vm, "setConsent", &args);
            js::checkpoint(vm);
        };
        set(vm);
        js::frames::each(vm, set);
    }
    /// What assistive technology hears of an element, as JSON. It is given by
    /// its number after `#`, or by the positions of nodes from the document
    /// on, with `s` for a shadow root.
    pub fn accessible(&mut self, path: &str) -> Option<String> {
        let vm = self.vm()?;
        let core = js::core(vm);
        core.update();
        let doc = &core.doc;
        let n = match path.strip_prefix('#') {
            Some(id) => rustium_dom::NodeId(id.parse().ok()?),
            None => path.split_whitespace().try_fold(doc.page, |n, step| match step {
                "s" => doc.element(n)?.shadow,
                i => doc.children(n).get(i.parse::<usize>().ok()?).copied(),
            })?,
        };
        doc.element(n)?;
        Some(crate::access::Access::new(core).describe(n))
    }
    /// Makes a report for those who observe them, as tests want.
    pub fn test_report(&mut self, message: &str) {
        let Some(vm) = self.vm() else { return };
        let message = vm.new_str(message);
        js::frames::told(vm, "testReport", &[message]);
        js::checkpoint(vm);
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

/// Handles a reply for the current realm.
pub(crate) fn deliver(vm: &mut Vm, reply: Reply) {
    js::js(vm).scripts.hurry = true;
    if js::core(vm).worker.is_some() {
        hand_over(vm, reply);
    } else {
        js::vitals::timed(vm, |vm| hand_over(vm, reply));
    }
}
fn hand_over(vm: &mut Vm, reply: Reply) {
    match reply.kind {
        Kind::Fetch(id) => js::fetched(vm, id, reply.result),
        Kind::Socket(id) => js::socket_event(vm, id, reply.result),
        Kind::Carrier(id) => js::carry::event(vm, id, reply.result),
        Kind::Mail(id) => js::mail(vm, id),
        Kind::Worker(id) => js::worker_event(vm, id, reply.result),
        Kind::Media(id) => js::media_news(vm, id),
        Kind::Capture(id) => js::capture::news(vm, id),
        Kind::Timing => {
            if let Ok(Payload::Timing(t)) = reply.result {
                js::window::timed(vm, *t);
            } else if let Ok(Payload::Unwelcome(u)) = reply.result {
                js::window::unwelcome(vm, "corp", &u.url, &u.dest, u.told);
            }
        }
        Kind::Idb => {
            if let Ok(Payload::News(items)) = reply.result {
                js::idb_news(vm, items);
            }
        }
        Kind::Service => {
            if let Ok(Payload::News(items)) = reply.result {
                js::service_news(vm, items);
            }
        }
        Kind::Audio => {
            if let Ok(Payload::News(items)) = reply.result {
                js::audio_news(vm, items);
            }
        }
        Kind::Script(id) => script::received(vm, id, reply.result),
        _ => js::core(vm).receive(reply),
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// The document shown for a response, made up for anything that is not one.
/// `around` is the encoding of the document that this one is a frame of.
pub(crate) fn to_markup(r: &Response, around: Option<&'static str>) -> Markup {
    Markup { rules: Rules::of(r), ..read_markup(r, around) }
}
fn read_markup(r: &Response, around: Option<&'static str>) -> Markup {
    let decode_html = |body, kind: &str| decode_html(body, kind, around, r.url.scheme == "file");
    let start = &r.body[..r.body.len().min(512)];
    let mime = mime_essence(&r.content_type());
    let looks_like_html = || String::from_utf8_lossy(start).trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']).starts_with('<');
    let url = escape(&r.url.to_string());
    let decoded = |(text, charset)| Markup { text, mime: mime.clone(), charset, rules: Rules::default() };
    let of_kind = |text| Markup { mime: mime.clone(), ..Markup::html(text) };
    let html = match mime.as_str() {
        m if is_xml(m) => return decoded(decode_xml(&r.body, &r.content_type())),
        "text/html" => return decoded(decode_html(&r.body, &r.content_type())),
        "" if looks_like_html() => return Markup { mime: "text/html".into(), ..decoded(decode_html(&r.body, "")) },
        m if plays(m) => return of_kind(format!(
            "<!doctype html><title>{url}</title><body style=\"margin:0;min-height:100vh;display:grid;place-items:center;background:#0e0e0e\">\
             <video controls autoplay name=media style=\"max-width:100%;max-height:100vh\"><source src=\"{url}\" type=\"{m}\"></video>"
        )),
        m if m.starts_with("image/") => return of_kind(format!(
            "<!doctype html><title>{url}</title><body style=\"margin:0;min-height:100vh;display:grid;place-items:center;background:#0e0e0e\">\
             <img src=\"{url}\" style=\"max-width:100%;max-height:100vh\">"
        )),
        m if m.starts_with("text/") || m.is_empty() || m.contains("json") || m.contains("javascript") || m.contains("xml") => {
            let (text, charset) = decode_html(&r.body, &r.content_type());
            let text = escape(&text);
            let text = format!("<pre style=\"white-space:pre-wrap;overflow-wrap:anywhere\">\n{text}</pre>");
            return Markup { text, mime: if m.is_empty() { "text/plain".into() } else { mime.clone() }, charset, rules: Rules::default() };
        }
        m => message_page("This file can't be displayed", &format!("Files of type {} are not supported yet.", escape(m))),
    };
    Markup::html(html)
}

/// Whether a kind of file is shown as a player.
fn plays(mime: &str) -> bool {
    mime != "audio/x-mpegurl" && (mime.starts_with("video/") || mime.starts_with("audio/")) && rustium_media::can_play(mime, false) as u8 > 0
}
/// The name of a response that is a file for the user rather than something to
/// look at.
pub fn attachment(r: &Response) -> Option<String> {
    let d = r.headers.get("content-disposition").unwrap_or("");
    let forced = d.split(';').next().is_some_and(|k| k.trim().eq_ignore_ascii_case("attachment"));
    let mime = mime_essence(&r.content_type());
    let shown = mime.is_empty() || plays(&mime) || is_xml(&mime) || ["text/", "image/"].iter().any(|p| mime.starts_with(p)) || mime.contains("json") || mime.contains("javascript") || mime.contains("xml");
    (forced || !shown && r.status < 400).then(|| file_name(d, &r.url))
}
/// A name for a file from a header and the address.
fn file_name(disposition: &str, url: &Url) -> String {
    let decode = |s: &str| String::from_utf8_lossy(&rustium_url::percent_decode(s.as_bytes())).into_owned();
    // Values can be quoted, with semicolons in them.
    let mut rest = disposition;
    let (mut plain, mut extended) = (None, None);
    while let Some(i) = rest.find(';') {
        rest = &rest[i + 1..];
        let Some((k, v)) = rest.split_once('=') else { break };
        let v = v.trim_start();
        let value = if let Some(q) = v.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = q.char_indices();
            let mut end = q.len();
            while let Some((i, c)) = chars.next() {
                match c {
                    '"' => {
                        end = i;
                        break;
                    }
                    '\\' => out.extend(chars.next().map(|c| c.1)),
                    c => out.push(c),
                }
            }
            rest = &q[end..];
            out
        } else {
            v.split(';').next().unwrap_or("").trim().to_string()
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "filename" => plain = Some(value),
            "filename*" => extended = value.splitn(3, '\'').nth(2).map(decode),
            _ => {}
        }
    }
    let from_url = || decode(url.pathname().rsplit('/').next().unwrap_or(""));
    extended.or(plain).filter(|n| !n.is_empty()).unwrap_or_else(from_url)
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

