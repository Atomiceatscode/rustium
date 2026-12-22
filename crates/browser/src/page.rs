//! A loaded page: its document, resources, layout and interaction state.

use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::{forms, images, webfonts::PageFonts};
use rustium_css::selector::Simple;
use rustium_css::style::{ContentItem, Cursor, Image};
use rustium_css::tokenizer::{tokenize, Token};
use rustium_css::{media, MatchContext, PseudoElement, StyleTree, Stylesheet, Stylist, Viewport};
use rustium_dom::{Document, NodeId};
use rustium_layout::{layout_document, FontContext, Fragment, FragmentKind, PageUnits};
use rustium_net::{decode_css, decode_html, mime_essence, Request, Response};
use rustium_paint::{
    content_extent, hit_test, paint, transform_matrix, Bitmap, Canvas, Hit, Matrix, Rect, Resources, Scene, Scroll,
};
use rustium_url::Url;
use std::collections::HashMap;
use std::rc::Rc;

/// An author style sheet, or one that is still loading.
struct Slot {
    sheet: Option<Rc<Stylesheet>>,
    media: Rc<[Token]>,
    layer: Option<Rc<str>>,
    /// Slots of `@import`ed sheets, which come before this one's own rules.
    imports: Vec<usize>,
    depth: usize,
}

/// How much work is needed before the next frame.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Dirty {
    Clean,
    Layout,
    Style,
    Sheets,
}

/// What a click asks the browser to do.
#[derive(Debug)]
pub enum Action {
    None,
    Navigate(Url, Request),
    OpenTab(Url),
}

pub struct Page {
    pub url: Url,
    pub title: String,
    pub doc: Document,
    base: Url,
    load: LoadId,
    slots: Vec<Slot>,
    roots: Vec<usize>,
    /// Images requested so far, with their pixel density.
    requested: HashMap<String, f32>,
    pending_sheets: usize,
    pending: usize,
    fonts: PageFonts,
    /// Computed styles depend on font metrics.
    font_units: bool,
    stylist: Option<Stylist>,
    styles: StyleTree,
    layout: Option<Fragment>,
    dirty: Dirty,
    res: Resources,
    pub scroll: Scroll,
    viewport: Viewport,
    hovered: Vec<NodeId>,
    active: Vec<NodeId>,
    focused: Option<NodeId>,
    focus_visible: bool,
    target: Option<NodeId>,
    /// Scroll to the URL's fragment once the page has a layout.
    seek_fragment: bool,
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

impl Page {
    pub fn new(load: LoadId, r: &Response, viewport: Viewport, fetcher: &Fetcher) -> Page {
        Page::from_html(load, &r.url, &to_html(r), viewport, fetcher)
    }

    pub fn from_html(load: LoadId, url: &Url, html: &str, viewport: Viewport, fetcher: &Fetcher) -> Page {
        // Scripts do not run yet, so `<noscript>` content is shown.
        let doc = rustium_html::parse(html, false);
        let base = doc
            .descendants(Document::ROOT)
            .find(|&n| doc.is_html(n, "base") && doc.attr(n, "href").is_some())
            .and_then(|n| url.join(doc.attr(n, "href")?).ok())
            .unwrap_or_else(|| url.clone());
        let mut p = Page {
            url: url.clone(),
            title: doc.title(),
            doc,
            base,
            load,
            slots: Vec::new(),
            roots: Vec::new(),
            requested: HashMap::new(),
            pending_sheets: 0,
            pending: 0,
            fonts: PageFonts::default(),
            font_units: false,
            stylist: None,
            styles: StyleTree::default(),
            layout: None,
            dirty: Dirty::Sheets,
            res: Resources::default(),
            scroll: Scroll::default(),
            viewport,
            hovered: Vec::new(),
            active: Vec::new(),
            focused: None,
            focus_visible: false,
            target: None,
            seek_fragment: url.fragment.is_some(),
        };
        p.collect_sheets(fetcher);
        p.collect_images(fetcher);
        p
    }

    // ---- loading ------------------------------------------------------

    /// Whether style sheets have arrived, so that the page can be shown.
    pub fn is_ready(&self) -> bool {
        self.pending_sheets == 0
    }
    pub fn is_idle(&self) -> bool {
        self.pending == 0
    }

    fn request(&mut self, fetcher: &Fetcher, kind: Kind, url: Url, accept: &str) -> bool {
        // Pages from the network must not read local files.
        if url.scheme == "file" && self.url.scheme != "file" {
            return false;
        }
        let request = Request {
            headers: vec![("Accept".into(), accept.into())],
            referrer: Some(self.url.clone()),
            ..Default::default()
        };
        self.pending += 1;
        fetcher.send(Job { load: self.load, kind, url, request });
        true
    }

    fn collect_sheets(&mut self, fetcher: &Fetcher) {
        let nodes: Vec<NodeId> = self.doc.descendants(Document::ROOT).collect();
        for n in nodes {
            let Some(e) = self.doc.element(n) else { continue };
            let is_css = e.attr("type").is_none_or(|t| t.trim().is_empty() || mime_essence(t) == "text/css");
            let media: Rc<[Token]> = tokenize(e.attr("media").unwrap_or("")).into();
            if e.name == "style" && is_css {
                let sheet = Stylesheet::parse(&self.doc.text_content(n));
                let slot = self.add_slot(media, None, 0);
                self.roots.push(slot);
                let base = self.base.clone();
                self.fill_slot(slot, sheet, &base, fetcher);
            } else if e.is_html("link") && is_css && e.attr("disabled").is_none() {
                let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
                let is_sheet = rel.split_ascii_whitespace().any(|r| r == "stylesheet");
                if !is_sheet || rel.split_ascii_whitespace().any(|r| r == "alternate") {
                    continue;
                }
                let Some(url) = e.attr("href").and_then(|h| self.base.join(h).ok()) else { continue };
                let slot = self.add_slot(media, None, 0);
                self.roots.push(slot);
                self.request_sheet(slot, url, fetcher);
            }
        }
    }

    fn add_slot(&mut self, media: Rc<[Token]>, layer: Option<Rc<str>>, depth: usize) -> usize {
        self.slots.push(Slot { sheet: None, media, layer, imports: Vec::new(), depth });
        self.slots.len() - 1
    }

    fn request_sheet(&mut self, slot: usize, url: Url, fetcher: &Fetcher) {
        if self.request(fetcher, Kind::Sheet(slot), url, "text/css,*/*;q=0.1") {
            self.pending_sheets += 1;
        }
    }

    fn fill_slot(&mut self, slot: usize, sheet: Stylesheet, base: &Url, fetcher: &Fetcher) {
        let depth = self.slots[slot].depth + 1;
        for i in &sheet.imports {
            // The limit also ends import cycles.
            let Some(url) = base.join(&i.url).ok().filter(|_| depth < 8) else { continue };
            let child = self.add_slot(i.media.clone(), i.layer.clone(), depth);
            self.slots[slot].imports.push(child);
            if media::matches(&i.media, &self.viewport) {
                self.request_sheet(child, url, fetcher);
            }
        }
        self.slots[slot].sheet = Some(Rc::new(sheet));
        self.dirty = Dirty::Sheets;
    }

    /// Author style sheets in cascade order.
    fn sheets(&self) -> Vec<Rc<Stylesheet>> {
        fn add(p: &Page, slot: usize, out: &mut Vec<Rc<Stylesheet>>) {
            let s = &p.slots[slot];
            if !media::matches(&s.media, &p.viewport) {
                return;
            }
            let start = out.len();
            for &i in &s.imports {
                add(p, i, out);
            }
            out.extend(s.sheet.clone());
            if s.layer.is_some() {
                for sheet in &mut out[start..] {
                    *sheet = Rc::new(sheet.nested_in(&Rc::from([]), s.layer.as_ref()));
                }
            }
        }
        let mut out = Vec::new();
        for &r in &self.roots {
            add(self, r, &mut out);
        }
        out
    }

    fn collect_images(&mut self, fetcher: &Fetcher) {
        let nodes: Vec<NodeId> = self.doc.descendants(Document::ROOT).collect();
        for n in nodes {
            let Some(e) = self.doc.element(n) else { continue };
            if e.is_html("img") {
                let Some(s) = images::select(&self.doc, n, &self.viewport) else { continue };
                if e.attr("src") != Some(&s.url) {
                    if let Some(e) = self.doc.element_mut(n) {
                        e.current_src = Some(s.url.clone());
                    }
                }
                self.request_image(&s.url, s.density, fetcher);
            } else if e.is_html("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) {
                if let Some(src) = e.attr("src").map(str::to_string) {
                    self.request_image(&src, 1.0, fetcher);
                }
            }
        }
    }

    fn request_image(&mut self, key: &str, density: f32, fetcher: &Fetcher) {
        if key.is_empty() || self.requested.contains_key(key) {
            return;
        }
        self.requested.insert(key.to_string(), density);
        if let Ok(url) = self.base.join(key) {
            let accept = "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
            self.request(fetcher, Kind::Image(key.to_string()), url, accept);
        }
    }

    /// Requests background images used by the current styles.
    fn collect_backgrounds(&mut self, fetcher: &Fetcher) {
        let mut urls: Vec<Rc<str>> = Vec::new();
        for n in self.doc.descendants(Document::ROOT) {
            let pseudo = |p| self.styles.pseudo(n, p);
            let all = [self.styles.get(n), pseudo(PseudoElement::Before), pseudo(PseudoElement::After)];
            for s in all.into_iter().flatten() {
                let layers = s.background.image.iter().chain(s.mask.image.iter()).filter_map(|i| match i {
                    Image::Url(u) => Some(u),
                    _ => None,
                });
                let content = s.content.iter().flat_map(|c| c.iter()).filter_map(|i| match i {
                    ContentItem::Url(u) => Some(u),
                    _ => None,
                });
                urls.extend(layers.chain(content).filter(|u| !self.requested.contains_key(&***u)).cloned());
            }
        }
        for u in urls {
            self.request_image(&u, 1.0, fetcher);
        }
    }

    /// Handles a finished request made by this page.
    pub fn receive(&mut self, reply: Reply, fetcher: &Fetcher) {
        self.pending = self.pending.saturating_sub(1);
        match (reply.kind, reply.result) {
            (Kind::Sheet(slot), result) => {
                self.pending_sheets = self.pending_sheets.saturating_sub(1);
                if let Ok(Payload::Response(r)) = result {
                    let mime = mime_essence(r.content_type());
                    // Standards mode insists on the right type.
                    if mime == "text/css" || mime.is_empty() || self.quirks() {
                        let css = decode_css(&r.body, r.content_type(), None);
                        let resolve = |u: &str| r.url.join(u).map_or_else(|_| u.to_string(), |u| u.to_string());
                        let sheet = Stylesheet::parse_resolving(&css, &resolve);
                        self.fill_slot(slot, sheet, &r.url, fetcher);
                    }
                }
            }
            (Kind::Image(key), Ok(Payload::Image(mut b))) => {
                let density = self.requested.get(&key).copied().unwrap_or(1.0);
                b.size = (b.size.0 / density, b.size.1 / density);
                self.res.add_image(&key, b);
                self.mark(Dirty::Layout);
            }
            (Kind::Font(url), result) => {
                let data = match result {
                    Ok(Payload::Font(d)) => Some(d),
                    _ => None,
                };
                self.fonts.receive(&url, data);
                self.mark(if self.font_units { Dirty::Style } else { Dirty::Layout });
            }
            _ => {}
        }
    }

    /// Requests the web fonts the page's text needs.
    fn collect_fonts(&mut self, restyled: bool, installed: &FontContext, fetcher: &Fetcher) {
        if restyled {
            self.fonts.find_needed(&self.doc, &self.styles);
        }
        for u in self.fonts.missing(installed) {
            let sent = self.base.join(&u).is_ok_and(|url| self.request(fetcher, Kind::Font(u.clone()), url, "*/*"));
            if !sent {
                self.fonts.receive(&u, None);
            }
        }
    }

    fn quirks(&self) -> bool {
        self.doc.quirks == rustium_dom::QuirksMode::Quirks
    }

    fn mark(&mut self, d: Dirty) {
        if d > self.dirty {
            self.dirty = d;
        }
    }

    // ---- rendering ----------------------------------------------------

    pub fn set_viewport(&mut self, v: Viewport) {
        if v != self.viewport {
            self.viewport = v;
            self.dirty = Dirty::Sheets;
        }
    }

    /// Brings styles and layout up to date.
    pub fn update(&mut self, fonts: &mut FontContext, fetcher: &Fetcher) {
        if self.dirty == Dirty::Clean {
            return;
        }
        if self.dirty == Dirty::Sheets || self.stylist.is_none() {
            let sheets = self.sheets();
            self.fonts.set_rules(&sheets, &self.viewport);
            self.stylist = Some(Stylist::new(&sheets, self.viewport, self.quirks()));
        }
        let restyle = self.dirty >= Dirty::Style || self.layout.is_none();
        self.fonts.install(fonts);
        if restyle {
            let cx = MatchContext {
                hovered: self.hovered.clone(),
                active: self.active.clone(),
                focused: self.focused,
                focus_visible: self.focus_visible,
                target: self.target,
            };
            if let Some(s) = &self.stylist {
                let units = PageUnits::new(fonts);
                self.styles = s.style_document(&self.doc, &cx, &units);
                self.font_units = units.used.get();
            }
            self.collect_backgrounds(fetcher);
        }
        self.collect_fonts(restyle, fonts, fetcher);
        self.fonts.install(fonts);
        let images = |u: &str| self.res.images.get(u).map(|b| b.size);
        let (w, h) = (self.viewport.width, self.viewport.height);
        self.layout = layout_document(&self.doc, &self.styles, fonts, &images, w, h);
        self.dirty = Dirty::Clean;
        if self.seek_fragment && self.is_ready() {
            self.seek_fragment = false;
            self.scroll_to_fragment();
        }
        self.clamp_scroll();
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Supplies an image directly, for the browser's own interface.
    pub fn add_image(&mut self, key: &str, b: Bitmap) {
        self.res.add_image(key, b);
        self.mark(Dirty::Layout);
    }

    /// The nearest `id` around a point.
    pub fn id_at(&mut self, x: f32, y: f32, fonts: &mut FontContext) -> Option<String> {
        let node = self.hit(x, y, fonts).node;
        self.ancestors(node).into_iter().find_map(|n| self.doc.attr(n, "id").map(str::to_string))
    }

    /// The size of the whole scrollable page in CSS pixels.
    pub fn size(&self) -> (f32, f32) {
        let (w, h) = self.layout.as_ref().map_or((0.0, 0.0), content_extent);
        (w.max(self.viewport.width), h.max(self.viewport.height))
    }

    fn scene<'a>(&'a self, layout: &'a Fragment) -> Scene<'a> {
        Scene { doc: &self.doc, page: layout, styles: &self.styles, scroll: &self.scroll, scale: self.viewport.scale }
    }

    pub fn paint(&mut self, canvas: &mut Canvas, fonts: &mut FontContext) {
        let mut res = std::mem::take(&mut self.res);
        if let Some(l) = &self.layout {
            paint(&self.scene(l), canvas, fonts, &mut res);
        }
        self.res = res;
        if let Some(r) = self.caret() {
            canvas.fill_box(&r, self.viewport.scale, [0, 0, 0, 255]);
        }
    }

    fn hit(&mut self, x: f32, y: f32, fonts: &mut FontContext) -> Hit {
        let mut res = std::mem::take(&mut self.res);
        let hit = self.layout.as_ref().map(|l| hit_test(&self.scene(l), x, y, fonts, &mut res)).unwrap_or_default();
        self.res = res;
        hit
    }

    /// The border box of an element's first fragment, in page coordinates.
    fn element_rect(&self, n: NodeId) -> Option<Rect> {
        find_fragment(self.layout.as_ref()?, n, 0.0, 0.0).map(|(f, x, y)| Rect::new(x, y, f.w, f.h))
    }

    /// The bounding box of every element that has one, in page coordinates and
    /// with transforms applied.
    pub fn element_rects(&self) -> HashMap<NodeId, Rect> {
        fn union(a: Rect, b: Rect) -> Rect {
            Rect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) }
        }
        struct Found {
            rect: Rect,
            /// Only an empty inline box, which counts for nothing beside others.
            empty: bool,
            /// Left and right edges of the content box.
            content: (f32, f32),
        }
        type Boxes = HashMap<NodeId, Found>;
        fn visit(f: &Fragment, (x, y): (f32, f32), m: &Matrix, fixed: (f32, f32), out: &mut Boxes) {
            for c in &f.children {
                let (x, y) = if c.fixed { (fixed.0 + c.x, fixed.1 + c.y) } else { (x + c.x, y + c.y) };
                let is_box = !matches!(c.kind, FragmentKind::Text(_) | FragmentKind::Shape(_));
                let r = Rect::new(x, y, c.w, c.h);
                let inner = if is_box && c.style.is_transformed() { m.then(transform_matrix(&c.style, r)) } else { *m };
                if let Some(n) = c.node.filter(|_| is_box) {
                    let (rect, empty) = (r.map(&inner), c.is_empty_inline());
                    let side = |i: usize| c.style.border(i) + c.padding[i];
                    let content = (rect.x0 + side(3), rect.x1 - side(1));
                    match out.get_mut(&n) {
                        Some(o) if !o.empty && empty => {}
                        Some(o) if !o.empty => o.rect = union(o.rect, rect),
                        _ => drop(out.insert(n, Found { rect, empty, content })),
                    }
                }
                visit(c, (x, y), &inner, fixed, out);
            }
        }
        let mut found = HashMap::new();
        if let Some(l) = &self.layout {
            visit(l, (0.0, 0.0), &Matrix::IDENTITY, self.scroll.page, &mut found);
        }
        // Blocks inside an inline element belong to its area, along with the
        // rest of the line they interrupt.
        let is_inline = |n: NodeId| {
            self.styles.get(n).is_some_and(|s| s.display == rustium_css::style::Display::Inline)
        };
        let order: Vec<NodeId> = self.doc.descendants(Document::ROOT).collect();
        let mut wide = std::collections::HashSet::new();
        for &n in order.iter().rev().filter(|&&n| is_inline(n)) {
            let mut area = found.get(&n).map(|f| f.rect);
            let mut blocks = false;
            for &k in self.doc.children(n) {
                let Some(s) = self.styles.get(k) else { continue };
                let block = !s.display.is_inline_level() && !s.is_floating() && !s.is_out_of_flow();
                if !block && !wide.contains(&k) {
                    continue;
                }
                if let Some(r) = found.get(&k).map(|f| f.rect) {
                    blocks = true;
                    area = Some(area.map_or(r, |a| union(a, r)));
                }
            }
            let Some(mut rect) = area.filter(|_| blocks) else { continue };
            wide.insert(n);
            let container = self.ancestors(self.doc.parent(n)).into_iter().find(|&a| !is_inline(a));
            if let Some(c) = container.and_then(|c| found.get(&c)) {
                (rect.x0, rect.x1) = c.content;
            }
            let content = (rect.x0, rect.x1);
            found.insert(n, Found { rect, empty: false, content });
        }
        found.into_iter().map(|(n, f)| (n, f.rect)).collect()
    }

    /// One line per element with a box: a selector path, then the left, top,
    /// width and height of its bounding box.
    pub fn dump_layout(&self) -> String {
        let rects = self.element_rects();
        let mut out = String::new();
        for n in self.doc.descendants(Document::ROOT) {
            let Some(r) = rects.get(&n) else { continue };
            let mut path = Vec::new();
            for a in self.ancestors(Some(n)) {
                let (Some(e), Some(p)) = (self.doc.element(a), self.doc.parent(a)) else { continue };
                let index = self.doc.children(p).iter().filter(|&&c| self.doc.element(c).is_some()).take_while(|&&c| c != a).count();
                path.push(format!("{}:{}", e.name, index + 1));
            }
            path.reverse();
            out += &format!("{}\t{:.4}\t{:.4}\t{:.4}\t{:.4}\n", path.join(">"), r.x0, r.y0, r.w(), r.h());
        }
        out
    }

    /// A caret after the text of the focused field, in viewport coordinates.
    fn caret(&self) -> Option<Rect> {
        let n = self.focused?;
        let (f, x, y) = find_fragment(self.layout.as_ref()?, n, 0.0, 0.0)?;
        fn last_text(f: &Fragment, x: f32, y: f32) -> Option<Rect> {
            let own = matches!(f.kind, FragmentKind::Text(_)).then(|| Rect::new(x + f.w, y, 1.0, f.h));
            f.children.iter().rev().find_map(|c| last_text(c, x + c.x, y + c.y)).or(own)
        }
        let style = &f.style;
        let left = x + style.border(3) + f.padding[3];
        let empty = forms::value(&self.doc, n).is_empty();
        let text = last_text(f, x, y).filter(|_| !empty);
        let size = style.text.font_size * 1.2;
        let mut r = text.unwrap_or_else(|| {
            let top = if self.doc.is_html(n, "textarea") { y + f.padding[0] + 1.0 } else { y + (f.h - size) / 2.0 };
            Rect::new(left, top, 1.0, size)
        });
        let edge = (x + f.w - style.border(1) - 2.0).max(left);
        r = Rect::new(r.x0.min(edge), r.y0, 1.0, r.h());
        let (sx, sy) = self.scroll.page;
        Some(Rect::new(r.x0 - sx, r.y0 - sy, r.w(), r.h()))
    }

    // ---- interaction --------------------------------------------------

    pub fn max_scroll(&self) -> (f32, f32) {
        if self.styles.viewport_locked {
            return (0.0, 0.0);
        }
        let (w, h) = self.size();
        ((w - self.viewport.width).max(0.0), (h - self.viewport.height).max(0.0))
    }

    fn clamp_scroll(&mut self) {
        let (mx, my) = self.max_scroll();
        let s = &mut self.scroll.page;
        *s = (s.0.clamp(0.0, mx), s.1.clamp(0.0, my));
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.scroll.page = (x, y);
        self.clamp_scroll();
    }

    /// Scrolls what is under the pointer, or the page if that cannot move.
    pub fn scroll_by(&mut self, x: f32, y: f32, dx: f32, dy: f32, fonts: &mut FontContext) {
        for (n, mx, my) in self.hit(x, y, fonts).scrollers.into_iter().rev() {
            let s = self.scroll.elements.entry(n).or_default();
            let next = ((s.0 + dx).clamp(0.0, mx), (s.1 + dy).clamp(0.0, my));
            if next != *s {
                *s = next;
                return;
            }
        }
        let (sx, sy) = self.scroll.page;
        self.scroll_to(sx + dx, sy + dy);
    }

    fn scroll_to_fragment(&mut self) {
        let Some(f) = &self.url.fragment.clone() else { return };
        let decoded = String::from_utf8_lossy(&rustium_url::percent_decode(f.as_bytes())).into_owned();
        let doc = &self.doc;
        let find = |id: &str| {
            doc.descendants(Document::ROOT)
                .find(|&n| doc.attr(n, "id") == Some(id) || (doc.is_html(n, "a") && doc.attr(n, "name") == Some(id)))
        };
        let target = find(f).or_else(|| find(&decoded));
        if self.target != target {
            self.target = target;
            if self.uses(|s| matches!(s, Simple::Target)) {
                self.mark(Dirty::Style);
            }
        }
        if let Some(r) = target.and_then(|n| self.element_rect(n)) {
            self.scroll_to(self.scroll.page.0, r.y0);
        } else if f.is_empty() || f.eq_ignore_ascii_case("top") {
            self.scroll_to(0.0, 0.0);
        }
    }

    /// Follows a link that only changes the fragment. Returns false if the
    /// URL is a different document.
    pub fn navigate_within(&mut self, url: &Url) -> bool {
        if url.fragment.is_none() || url.without_fragment() != self.url.without_fragment() {
            return false;
        }
        self.url = url.clone();
        self.scroll_to_fragment();
        true
    }

    fn ancestors(&self, n: Option<NodeId>) -> Vec<NodeId> {
        std::iter::successors(n, |&n| self.doc.parent(n)).collect()
    }

    /// Updates `:hover` and returns the cursor and the link under it.
    pub fn hover(&mut self, x: f32, y: f32, fonts: &mut FontContext) -> (Cursor, Option<String>) {
        let hit = self.hit(x, y, fonts);
        let chain = self.ancestors(hit.node);
        if chain != self.hovered {
            self.hovered = chain;
            if self.uses(|s| matches!(s, Simple::Hover)) {
                self.mark(Dirty::Style);
            }
        }
        let link = self.link_at(&self.hovered).map(|u| u.to_string());
        let style = hit.node.and_then(|n| self.styles.get(n));
        let cursor = style.map_or(Cursor::Auto, |s| s.text.cursor);
        (cursor, link)
    }

    /// Whether the page's styles can depend on what `f` accepts.
    fn uses(&self, f: impl Fn(&Simple) -> bool) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.uses(f))
    }

    /// Updates `:active` when the mouse button goes down or up.
    pub fn press(&mut self, down: bool) {
        self.active = if down { self.hovered.clone() } else { Vec::new() };
        if self.uses(|s| matches!(s, Simple::Active)) {
            self.mark(Dirty::Style);
        }
    }

    fn focus(&mut self, n: Option<NodeId>) {
        if self.focused != n {
            self.focused = n;
            // Mouse clicks show focus only on elements that take text.
            self.focus_visible = n.is_some();
            self.mark(Dirty::Style);
        }
    }

    pub fn needs_update(&self) -> bool {
        self.dirty != Dirty::Clean
    }

    fn link_at(&self, chain: &[NodeId]) -> Option<Url> {
        let n = chain.iter().find(|&&n| {
            self.doc.element(n).is_some_and(|e| matches!(e.name.as_str(), "a" | "area") && e.attr("href").is_some())
        })?;
        self.base.join(self.doc.attr(*n, "href")?).ok()
    }

    pub fn click(&mut self, x: f32, y: f32, new_tab: bool, fonts: &mut FontContext) -> Action {
        let hit = self.hit(x, y, fonts);
        let chain = self.ancestors(hit.node);
        let control = |doc: &Document, n: NodeId| {
            ["input", "button", "select", "textarea"].iter().any(|t| doc.is_html(n, t))
        };
        let mut target = chain.iter().copied().find(|&n| control(&self.doc, n));
        if let (None, Some(label)) = (target, chain.iter().copied().find(|&n| self.doc.is_html(n, "label"))) {
            target = match self.doc.attr(label, "for") {
                Some(id) => self.doc.descendants(Document::ROOT).find(|&n| self.doc.attr(n, "id") == Some(id)),
                None => self.doc.descendants(label).find(|&n| control(&self.doc, n)),
            };
        }
        if let Some(n) = target {
            let field = forms::is_text_field(&self.doc, n);
            self.focus(field.then_some(n));
            if field {
                return Action::None;
            }
            return match forms::activate(&mut self.doc, n) {
                forms::Activation::Submit(b) => self.submit(b, Some(b)),
                forms::Activation::Changed => {
                    self.mark(Dirty::Style);
                    Action::None
                }
                forms::Activation::Nothing => Action::None,
            };
        }
        self.focus(None);
        if let Some(url) = self.link_at(&chain) {
            if url.scheme == "javascript" || (url.scheme == "file" && self.url.scheme != "file") {
                return Action::None;
            }
            if new_tab {
                return Action::OpenTab(url);
            }
            return Action::Navigate(url, Request { referrer: Some(self.url.clone()), ..Default::default() });
        }
        // Clicking a summary opens or closes its details.
        if let Some(&s) = chain.iter().find(|&&n| self.doc.is_html(n, "summary")) {
            if let Some(d) = self.doc.parent(s).filter(|&d| self.doc.is_html(d, "details")) {
                let open = self.doc.attr(d, "open").is_some();
                forms::set_attr(&mut self.doc, d, "open", (!open).then_some(""));
                self.mark(Dirty::Style);
            }
        }
        Action::None
    }

    fn submit(&self, control: NodeId, submitter: Option<NodeId>) -> Action {
        let form = forms::form_of(&self.doc, control);
        match form.and_then(|f| forms::submit(&self.doc, f, submitter, &self.base, &self.url)) {
            Some((url, mut request)) => {
                request.referrer = Some(self.url.clone());
                Action::Navigate(url, request)
            }
            None => Action::None,
        }
    }

    pub fn has_focus(&self) -> bool {
        self.focused.is_some()
    }

    /// Types into the focused field.
    pub fn type_text(&mut self, text: &str) {
        let Some(n) = self.focused else { return };
        let mut v = forms::value(&self.doc, n);
        v.extend(text.chars().filter(|c| !c.is_control()));
        forms::set_value(&mut self.doc, n, &v);
        self.mark(Dirty::Style);
    }

    pub fn backspace(&mut self) {
        let Some(n) = self.focused else { return };
        let mut v = forms::value(&self.doc, n);
        v.pop();
        forms::set_value(&mut self.doc, n, &v);
        self.mark(Dirty::Style);
    }

    /// Enter submits the form, or adds a line to a text area.
    pub fn enter(&mut self) -> Action {
        let Some(n) = self.focused else { return Action::None };
        if self.doc.is_html(n, "textarea") {
            let v = forms::value(&self.doc, n) + "\n";
            forms::set_value(&mut self.doc, n, &v);
            self.mark(Dirty::Style);
            return Action::None;
        }
        self.submit(n, None)
    }

    pub fn blur(&mut self) {
        self.focus(None);
    }

    /// The address of the page's icon.
    pub fn icon_url(&self) -> Option<Url> {
        let link = self.doc.descendants(Document::ROOT).find(|&n| {
            self.doc.is_html(n, "link")
                && self.doc.attr(n, "href").is_some()
                && self.doc.attr(n, "rel").is_some_and(|r| r.to_ascii_lowercase().split_ascii_whitespace().any(|r| r == "icon"))
        });
        match link {
            Some(n) => self.base.join(self.doc.attr(n, "href")?).ok(),
            None if matches!(self.url.scheme.as_str(), "http" | "https") => self.url.join("/favicon.ico").ok(),
            None => None,
        }
    }
}

/// The first fragment of an element, with its page position.
fn find_fragment(f: &Fragment, n: NodeId, x: f32, y: f32) -> Option<(&Fragment, f32, f32)> {
    let (x, y) = (x + f.x, y + f.y);
    if f.node == Some(n) && !matches!(f.kind, FragmentKind::Text(_)) {
        return Some((f, x, y));
    }
    f.children.iter().find_map(|c| find_fragment(c, n, x, y))
}
