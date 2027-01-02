//! Loading a page without a window, for screenshots and DOM dumps.

use rustium_engine::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use rustium_engine::{desk, Action, Key, Modifiers, Page, Shared};
use crate::Options;
use rustium_css::Viewport;
use rustium_net::{CacheMode, Request};
use rustium_paint::Canvas;
use rustium_url::Url;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// How long a page that has loaded may keep itself busy.
const PATIENCE: Duration = Duration::from_secs(5);

pub fn run(o: &Options) -> Result<(), String> {
    rustium_engine::silence();
    let (tx, rx) = channel::<Reply>();
    let fetcher = Fetcher::new(move |r| drop(tx.send(r)));
    let env = Shared::new(fetcher);
    if o.hide_scrollbars || o.full_page {
        env.scrollbar.set(0.0);
    }
    env.scripting.set(o.scripting);
    let mut last = 0;
    for url in &o.urls {
        let (w, h) = o.size.unwrap_or((800.0, 600.0));
        let viewport = Viewport { width: w, height: h, scale: o.scale.unwrap_or(1.0), dark: o.dark, ..Default::default() };
        let deadline = Instant::now() + Duration::from_millis(o.timeout_ms);
        let (mut url, mut request, mut referrer) = (url.clone(), Request::default(), None::<Url>);
        // Pages can send us elsewhere, though not forever.
        let mut page = 'pages: loop {
            last += 1;
            let load = LoadId(last);
            request.headers.push(("Accept".into(), crate::view::ACCEPT.into()));
            env.fetcher.send(Job { load, kind: Kind::Document, url: url.clone(), request, initiator: None });
            rustium_engine::prepare();
            let reply = loop {
                let r = wait(&rx, deadline).ok_or("timed out waiting for the page")?;
                if r.load == load {
                    break r;
                }
            };
            let response = match reply.result {
                Ok(Payload::Response(r)) => r,
                Ok(_) => return Err("unexpected kind of response".into()),
                Err(e) => return Err(format!("{url}: {e}")),
            };
            let mut page = Page::new(load, &response, viewport, &env);
            page.move_unwatched();
            if let Some(r) = &referrer {
                page.set_referrer(&r.to_string());
            }
            let next = settle(&mut page, &rx, deadline, o);
            match next {
                Some(Action::Navigate { url: to, request: r, .. }) if last < 20 => {
                    page.leave();
                    referrer = Some(page.url.clone());
                    (url, request) = (to, r);
                }
                Some(Action::Reload) if last < 5 => {
                    url = page.url.clone();
                    request = Request { cache: CacheMode::NoCache, ..Default::default() };
                }
                _ => break 'pages page,
            }
        };
        for code in &o.evaluate {
            match page.evaluate(code) {
                Ok(s) => println!("{s}"),
                Err(e) => println!("{e}"),
            }
            settle(&mut page, &rx, deadline.max(Instant::now() + PATIENCE), o);
        }
        if o.dump_dom {
            println!("{}", page.doc.inner_html(rustium_dom::Document::ROOT));
        }
        if o.dump_layout {
            print!("{}", page.dump_layout());
        }
        if let Some(path) = &o.screenshot {
            if o.full_page {
                let (_, h) = page.size();
                page.set_viewport(Viewport { height: h.min(16384.0), ..viewport });
                page.update();
            }
            screenshot(&mut page, path)?;
        }
    }
    Ok(())
}

/// Input that a test page asks for with console messages: `INPUT:` and a name,
/// then the steps. The page hears from `__inputDone(name)` when they are done.
/// Steps are set apart by tabs, and their parts by U+001F.
#[derive(Default)]
struct Script {
    steps: VecDeque<Step>,
    pause: Option<Instant>,
    /// The window that input is for, if not the page.
    window: Option<u32>,
    /// What the last question was answered with, as JSON.
    answer: Option<String>,
}
enum Step {
    Input(Vec<String>),
    Done(String),
}

impl Script {
    fn read(&mut self, text: &str) {
        let mut parts = text.split('\t');
        let Some(id) = parts.next() else { return };
        self.steps.extend(parts.map(|p| Step::Input(p.split('\u{1f}').map(str::to_string).collect())));
        self.steps.push_back(Step::Done(id.to_string()));
    }

    /// Does the next step if it is time. Returns whether it did something.
    fn play(&mut self, page: &mut Page) -> bool {
        if self.pause.is_some_and(|p| Instant::now() < p) {
            return false;
        }
        self.pause = None;
        let step = match self.steps.pop_front() {
            None => return false,
            Some(Step::Done(id)) => {
                let answer = self.answer.take().unwrap_or("undefined".into());
                let id: String = id.chars().filter(char::is_ascii_digit).collect();
                let tell = format!("(function f(w) {{ try {{ w.__inputDone?.({id}, {answer}) }} catch {{}} for (let i = 0; i < w.length; i++) f(w[i]) }})(window)");
                drop(page.evaluate(&tell));
                for w in page.windows() {
                    page.within(w, |p| drop(p.evaluate(&tell)));
                }
                return true;
            }
            Some(Step::Input(s)) => s,
        };
        let text = |i: usize| step.get(i).map_or("", String::as_str);
        let num = |i: usize| text(i).parse::<f32>().unwrap_or(0.0);
        let keys = |i: usize| {
            let has = |c| text(i).contains(c);
            Modifiers { ctrl: has('c'), shift: has('s'), alt: has('a'), meta: has('m') }
        };
        let key = || Key { key: text(1).into(), code: text(2).into(), text: Some(text(3).to_string()).filter(|t| !t.is_empty()), repeat: false };
        // `in` and a number: what follows is for the window that has this
        // number as `__inputWindow`.
        if text(0) == "in" {
            let is = |p: &mut Page| p.evaluate("String(window.__inputWindow)").is_ok_and(|s| s == text(1));
            self.window = page.windows().into_iter().find(|&w| page.within(w, is) == Some(true));
            return true;
        }
        let mut play = |page: &mut Page| match text(0) {
            "wait" => self.pause = Some(Instant::now() + Duration::from_millis(num(1) as u64)),
            "move" => drop(page.mouse_move(num(1), num(2), keys(3))),
            "down" => page.mouse_down(num(1), num(2), num(3) as i32, keys(4)),
            "up" => page.mouse_up(num(1), num(2), num(3) as i32, keys(4)),
            "wheel" => page.wheel(num(1), num(2), num(3), num(4), keys(5)),
            "forget" => page.clear_cookies(),
            // Latitude, longitude, accuracy and so on; `error`; or nothing.
            "place" => {
                let at = |i: usize| text(i).parse::<f64>().ok();
                desk::pretend_place(match text(1) {
                    "" => None,
                    "error" => Some(Err(false)),
                    _ => Some(Ok(std::array::from_fn(|i| at(i + 1)))),
                });
            }
            // Answers the next question about files.
            "pick" => desk::pretend_picked((1..).map(text).take_while(|s| !s.is_empty()).map(Into::into).collect()),
            "pretend" => desk::pretend(text(1), Some(text(2).to_string()).filter(|s| !s.is_empty())),
            "ask" => self.answer = desk::pretended(text(1)),
            "access" => self.answer = page.accessible(text(1)),
            "show" => page.show(text(1) == "1"),
            "consent" => page.set_consent(text(1), text(2)),
            "report" => page.test_report(text(1)),
            "keydown" => drop(page.key_down(&key(), keys(4))),
            "keyup" => page.key_up(&key(), keys(4)),
            _ => {}
        };
        match self.window {
            Some(w) => drop(page.within(w, play)),
            None => play(page),
        }
        true
    }
}

/// Lets a page load and run until nothing more happens, or it goes elsewhere.
fn settle(page: &mut Page, rx: &Receiver<Reply>, mut deadline: Instant, o: &Options) -> Option<Action> {
    let mut loaded = false;
    let mut heard = Instant::now();
    let mut told = false;
    let mut input = Script::default();
    // Some pages only show themselves after a while.
    let idle = if o.screenshot.is_some() && !o.reftest { 4000.0 } else { 1000.0 };
    loop {
        page.tick();
        page.update_shown();
        let mut done = false;
        for (level, text) in page.console.drain(..) {
            done |= o.until_console.as_ref().is_some_and(|t| text.starts_with(t));
            if let Some(t) = text.strip_prefix("INPUT:").filter(|_| o.input_from_console) {
                input.read(t);
                continue;
            }
            if o.logging {
                eprintln!("[{level}] {text}");
            }
        }
        if done {
            return None;
        }
        for a in std::mem::take(&mut page.actions) {
            match a {
                Action::Navigate { .. } | Action::Reload => return Some(a),
                Action::OpenTab(url) => page.open(url),
                Action::Go(n) => page.restore_by(n),
                _ => {}
            }
        }
        let now = Instant::now();
        if input.play(page) && now < deadline {
            continue;
        }
        if page.is_loaded() && !loaded {
            loaded = true;
            if o.until_console.is_none() && !o.reftest {
                deadline = deadline.min(now + PATIENCE);
            }
        }
        // Workers and servers get a moment to answer.
        let quiet = heard + Duration::from_millis(400);
        let listening = page.is_listening() && now < quiet;
        let settled = !listening && page.is_settled(idle) && (o.until_console.is_none() || page.next_wake().is_none() && !page.is_listening());
        let root = page.doc.document_element().filter(|_| o.reftest);
        let class = root.and_then(|r| page.doc.attr(r, "class")).unwrap_or_default();
        let held = class.split_ascii_whitespace().any(|c| c == "reftest-wait");
        if settled && held && !told {
            told = true;
            drop(page.evaluate("document.documentElement.dispatchEvent(new Event('TestRendered', { bubbles: true })), 0"));
            continue;
        }
        if settled && !held && input.steps.is_empty() || now >= deadline {
            return None;
        }
        let until = page.next_wake().map_or(deadline, |w| w.min(deadline));
        let until = input.pause.map_or(until, |p| p.min(until));
        let until = if listening { until.min(quiet) } else { until };
        if let Some(r) = wait(rx, until) {
            page.receive(r);
            heard = Instant::now();
            // Whatever else has arrived is dealt with at once.
            while heard.elapsed() < Duration::from_millis(10) {
                let Ok(r) = rx.try_recv() else { break };
                page.receive(r);
            }
        }
    }
}

fn wait(rx: &Receiver<Reply>, deadline: Instant) -> Option<Reply> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

fn screenshot(page: &mut Page, path: &str) -> Result<(), String> {
    let v = page.viewport();
    let (w, h) = ((v.width * v.scale).round() as i32, (v.height * v.scale).round() as i32);
    let mut canvas = Canvas::new(w, h);
    // For finding out how long drawing takes.
    if let Some(n) = std::env::var("RUSTIUM_PAINTS").ok().and_then(|n| n.parse::<u32>().ok()) {
        let mut times: Vec<f64> = (0..n.max(1))
            .map(|_| {
                if let Some(by) = std::env::var("RUSTIUM_SCROLL").ok().and_then(|n| n.parse().ok()) {
                    page.scroll_by(1.0, 1.0, 0.0, by);
                    page.update();
                }
                let start = std::time::Instant::now();
                page.paint(&mut Canvas::new(canvas.width, canvas.height));
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        eprintln!("drawing takes {:.1} ms, {:.1} at best", times[times.len() / 2], times[0]);
    }
    page.paint(&mut canvas);
    let bytes: Vec<u8> = canvas.pixels.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut png, &bytes, w as u32, h as u32, image::ColorType::Rgba8, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let png = png.into_inner();
    match rustium_gate::gate() {
        Some(g) => g.ask("picture is", &png).unwrap_or(Err("it cannot be saved".to_string())),
        None => std::fs::write(path, &png).map_err(|e| e.to_string()),
    }
    .map_err(|e| format!("{path}: {e}"))?;
    eprintln!("{} bytes written to file {path}", png.len());
    Ok(())
}
