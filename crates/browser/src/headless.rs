//! Loading a page without a window, for screenshots and DOM dumps.

use rustium_engine::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use rustium_engine::{Action, Page, Shared};
use crate::Options;
use rustium_css::Viewport;
use rustium_net::{CacheMode, Request};
use rustium_paint::Canvas;
use rustium_url::Url;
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
            request.headers.push(("Accept".into(), crate::ui::ACCEPT.into()));
            env.fetcher.send(Job { load, kind: Kind::Document, url: url.clone(), request });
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

/// Lets a page load and run until nothing more happens, or it goes elsewhere.
fn settle(page: &mut Page, rx: &Receiver<Reply>, mut deadline: Instant, o: &Options) -> Option<Action> {
    let mut loaded = false;
    let mut heard = Instant::now();
    let mut told = false;
    loop {
        page.tick();
        page.update();
        let mut done = false;
        for (level, text) in page.console.drain(..) {
            done |= o.until_console.as_ref().is_some_and(|t| text.starts_with(t));
            if o.logging {
                eprintln!("[{level}] {text}");
            }
        }
        if done {
            return None;
        }
        let next = page.actions.drain(..).find(|a| matches!(a, Action::Navigate { .. } | Action::Reload));
        if next.is_some() {
            return next;
        }
        let now = Instant::now();
        if page.is_loaded() && !loaded {
            loaded = true;
            if o.until_console.is_none() && !o.reftest {
                deadline = deadline.min(now + PATIENCE);
            }
        }
        // Workers and servers get a moment to answer.
        let quiet = heard + Duration::from_millis(400);
        let listening = page.is_listening() && now < quiet;
        let settled = !listening && page.is_settled(1000.0) && (o.until_console.is_none() || page.next_wake().is_none() && !page.is_listening());
        let root = page.doc.document_element().filter(|_| o.reftest);
        let class = root.and_then(|r| page.doc.attr(r, "class")).unwrap_or_default();
        let held = class.split_ascii_whitespace().any(|c| c == "reftest-wait");
        if settled && held && !told {
            told = true;
            drop(page.evaluate("document.documentElement.dispatchEvent(new Event('TestRendered', { bubbles: true })), 0"));
            continue;
        }
        if settled && !held || now >= deadline {
            return None;
        }
        let until = page.next_wake().map_or(deadline, |w| w.min(deadline));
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
    page.paint(&mut canvas);
    let bytes: Vec<u8> = canvas.pixels.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut png, &bytes, w as u32, h as u32, image::ColorType::Rgba8, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let png = png.into_inner();
    std::fs::write(path, &png).map_err(|e| format!("{path}: {e}"))?;
    eprintln!("{} bytes written to file {path}", png.len());
    Ok(())
}
