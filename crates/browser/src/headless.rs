//! Loading a page without a window, for screenshots and DOM dumps.

use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::page::Page;
use crate::Options;
use rustium_css::Viewport;
use rustium_layout::FontContext;
use rustium_net::Request;
use rustium_paint::Canvas;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

pub fn run(o: &Options) -> Result<(), String> {
    let (tx, rx) = channel::<Reply>();
    let fetcher = Fetcher::new(move |r| drop(tx.send(r)));
    let mut fonts = FontContext::new();
    for url in &o.urls {
        let (w, h) = o.size.unwrap_or((800.0, 600.0));
        let viewport = Viewport { width: w, height: h, scale: o.scale.unwrap_or(1.0), dark: o.dark };
        let deadline = Instant::now() + Duration::from_millis(o.timeout_ms);
        let load = LoadId(0);
        let request = Request { headers: vec![("Accept".into(), crate::ui::ACCEPT.into())], ..Default::default() };
        fetcher.send(Job { load, kind: Kind::Document, url: url.clone(), request });
        let reply = wait(&rx, deadline).ok_or("timed out waiting for the page")?;
        let response = match reply.result {
            Ok(Payload::Response(r)) => r,
            Ok(_) => return Err("unexpected kind of response".into()),
            Err(e) => return Err(format!("{url}: {e}")),
        };
        let mut page = Page::new(load, &response, viewport, &fetcher);
        // Styles can ask for more images, so settle until nothing is left.
        loop {
            while !page.is_idle() {
                let Some(r) = wait(&rx, deadline) else { break };
                page.receive(r, &fetcher);
            }
            page.update(&mut fonts, &fetcher);
            if page.is_idle() || Instant::now() >= deadline {
                break;
            }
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
                page.update(&mut fonts, &fetcher);
            }
            screenshot(&mut page, &mut fonts, path, o)?;
        }
    }
    Ok(())
}

fn wait(rx: &Receiver<Reply>, deadline: Instant) -> Option<Reply> {
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

fn screenshot(page: &mut Page, fonts: &mut FontContext, path: &str, o: &Options) -> Result<(), String> {
    let v = page.viewport();
    let (w, h) = ((v.width * v.scale).round() as i32, (v.height * v.scale).round() as i32);
    let mut canvas = Canvas::new(w, h);
    page.paint(&mut canvas, fonts);
    if !o.hide_scrollbars && !o.full_page {
        crate::ui::draw_scrollbar(page, &mut canvas);
    }
    let bytes: Vec<u8> = canvas.pixels.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut png, &bytes, w as u32, h as u32, image::ColorType::Rgba8, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let png = png.into_inner();
    std::fs::write(path, &png).map_err(|e| format!("{path}: {e}"))?;
    eprintln!("{} bytes written to file {path}", png.len());
    Ok(())
}
