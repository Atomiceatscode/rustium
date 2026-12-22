//! Pages as the browser sees them.

use crate::core::{Core, Env};
use crate::fetcher::{LoadId, Reply};
use rustium_css::Viewport;
use rustium_html::Step;
use rustium_net::{decode_html, mime_essence, Response};
use rustium_url::Url;
use std::ops::{Deref, DerefMut};

/// A document that is loading or shown.
pub struct Page {
    core: Box<Core>,
}

impl Deref for Page {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}
impl DerefMut for Page {
    fn deref_mut(&mut self) -> &mut Core {
        &mut self.core
    }
}

impl Page {
    pub fn new(load: LoadId, r: &Response, viewport: Viewport, env: &Env) -> Page {
        Page::from_html(load, &r.url, &to_html(r), viewport, env)
    }

    pub fn from_html(load: LoadId, url: &Url, html: &str, viewport: Viewport, env: &Env) -> Page {
        let mut core = Box::new(Core::new(load, url, html, false, viewport, env));
        // Scripts are skipped.
        while matches!(core.parse(), Some(Step::Script(_))) {}
        core.tasks.clear();
        Page { core }
    }

    pub fn receive(&mut self, reply: Reply) {
        self.core.receive(reply);
        self.core.tasks.clear();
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

