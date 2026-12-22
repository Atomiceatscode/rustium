//! A loaded page: its document, resources and layout.

use crate::fetcher::{Fetcher, Job, Kind, LoadId, Payload, Reply};
use crate::mutate::{LiveIterator, LiveRange, Observer};
use crate::sheets::Slot;
use crate::{forms, images, webfonts::PageFonts};
use rustium_css::style::{ContentItem, Image};
use rustium_css::{MatchContext, PseudoElement, StyleTree, Stylesheet, Stylist, Viewport};
use rustium_dom::{Document, NodeId};
use rustium_html::{Options, Step, TreeBuilder};
use rustium_layout::{layout_document, FontContext, Fragment, FragmentKind, PageUnits};
use rustium_net::{decode_css, mime_essence, Request, Response};
use rustium_paint::{
    content_extent, hit_test, paint, transform_matrix, Bitmap, Canvas, Hit, Matrix, Rect, Resources, Scene, Scroll,
};
use rustium_url::Url;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};

/// What the pages of a browser have in common.
pub struct Shared {
    pub fonts: RefCell<FontContext>,
    pub fetcher: Fetcher,
}
pub type Env = Rc<Shared>;

impl Shared {
    pub fn new(fetcher: Fetcher) -> Env {
        Rc::new(Shared { fonts: RefCell::new(FontContext::new()), fetcher })
    }
}

/// How much work is needed before the next frame.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub(crate) enum Dirty {
    Clean,
    Layout,
    Style,
    Sheets,
}

/// What a page asks the browser to do.
#[derive(Debug)]
pub enum Action {
    /// Goes to another document, in place of the current history entry if
    /// `replace` is set.
    Navigate { url: Url, request: Request, replace: bool },
    OpenTab(Url),
    /// The page changed its own address.
    SetUrl { url: Url, replace: bool },
    /// Moves through the history.
    Go(i32),
    Reload,
    Close,
}

impl Action {
    pub fn navigate(url: Url, request: Request) -> Action {
        Action::Navigate { url, request, replace: false }
    }
}

/// An image that the page has asked for, by the URL it uses.
#[derive(Default)]
pub(crate) struct ImageState {
    /// Image pixels per CSS pixel.
    pub density: f32,
    /// `Some(false)` is a failure.
    pub loaded: Option<bool>,
    /// Elements that want to know when it is there.
    pub waiting: Vec<NodeId>,
}

/// A script or style sheet requested before the parser got to it.
pub(crate) enum Preload {
    Pending(Vec<Kind>),
    Done(Result<Response, String>),
}

/// Something to do once no script is running.
#[derive(Debug, Clone)]
pub(crate) enum Task {
    /// Fires a simple event at a node, or at the window.
    Event { target: Option<NodeId>, kind: &'static str, bubbles: bool },
}

/// Work for scripts that a change of the document has caused.
#[derive(Debug, Clone)]
pub(crate) enum After {
    /// A script element that may be ready to run.
    Script(NodeId),
    /// The element has an attribute with the code of an event handler.
    Handler(NodeId, String),
    Connected(NodeId),
    Disconnected(NodeId),
    Attribute { node: NodeId, name: String, ns: Option<String>, old: Option<String>, new: Option<String> },
    /// The records of mutation observers are waiting.
    Observers,
}

pub struct Core {
    pub env: Env,
    pub url: Url,
    pub doc: Document,
    pub(crate) base: Url,
    pub(crate) load: LoadId,
    pub(crate) parser: Option<Box<TreeBuilder>>,
    /// Scripts run on this page.
    pub(crate) scripting: bool,
    pub(crate) slots: Vec<Slot>,
    /// Style sheets by the element that they come from.
    pub(crate) sheet_of: HashMap<NodeId, usize>,
    /// Constructed sheets that a document or shadow root uses.
    pub(crate) adopted: HashMap<NodeId, Vec<usize>>,
    pub(crate) images: HashMap<String, ImageState>,
    pub(crate) preloads: HashMap<String, Preload>,
    pub(crate) pending_sheets: usize,
    /// Requests that delay the `load` event.
    pub(crate) pending: usize,
    /// Requests that do not.
    pub(crate) background: usize,
    pub(crate) web_fonts: PageFonts,
    /// Computed styles depend on font metrics.
    font_units: bool,
    pub(crate) stylist: Option<Stylist>,
    pub(crate) styles: StyleTree,
    pub(crate) layout: Option<Fragment>,
    pub(crate) dirty: Dirty,
    pub(crate) res: Resources,
    pub scroll: Scroll,
    pub(crate) viewport: Viewport,
    pub(crate) hovered: Vec<NodeId>,
    pub(crate) active: Vec<NodeId>,
    pub(crate) focused: Option<NodeId>,
    pub(crate) focus_visible: bool,
    pub(crate) target: Option<NodeId>,
    /// Scroll to the URL's fragment once the page has a layout.
    seek_fragment: bool,
    /// Requests to the browser that it has not seen yet.
    pub actions: Vec<Action>,
    pub(crate) tasks: VecDeque<Task>,
    pub(crate) after: VecDeque<After>,
    pub(crate) observers: BTreeMap<u32, Observer>,
    pub(crate) ranges: Vec<Weak<LiveRange>>,
    pub(crate) iterators: Vec<Weak<LiveIterator>>,
    /// The documents of nodes outside any tree, where that is not the page's.
    pub(crate) owners: HashMap<NodeId, NodeId>,
}

impl Core {
    pub(crate) fn new(load: LoadId, url: &Url, html: &str, scripting: bool, viewport: Viewport, env: &Env) -> Core {
        let mut c = Core {
            env: env.clone(),
            url: url.clone(),
            doc: Document::new(),
            base: url.clone(),
            load,
            parser: Some(Box::new(TreeBuilder::new(html, &Options { scripting, shadow_roots: true }))),
            scripting,
            slots: Vec::new(),
            sheet_of: HashMap::new(),
            adopted: HashMap::new(),
            images: HashMap::new(),
            preloads: HashMap::new(),
            pending_sheets: 0,
            pending: 0,
            background: 0,
            web_fonts: PageFonts::default(),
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
            actions: Vec::new(),
            tasks: VecDeque::new(),
            after: VecDeque::new(),
            observers: BTreeMap::new(),
            ranges: Vec::new(),
            iterators: Vec::new(),
            owners: HashMap::new(),
        };
        if scripting {
            c.preload(html);
        }
        c
    }

    // ---- loading ------------------------------------------------------

    /// Parses up to the next script. Returns it, or nothing at the end.
    pub(crate) fn parse(&mut self) -> Option<Step> {
        let mut p = self.parser.take()?;
        let first = self.doc.len();
        let step = p.resume(&mut self.doc);
        self.parser = Some(p);
        for i in first..self.doc.len() {
            let n = NodeId(i as u32);
            if self.doc.element(n).is_some() && self.in_page(n) {
                self.arrived(n);
            }
        }
        self.mark(Dirty::Style);
        if step == Step::Done {
            self.parser = None;
        }
        Some(step)
    }

    /// Finds the scripts and style sheets of a page and requests them, so
    /// that they do not have to wait for each other.
    fn preload(&mut self, html: &str) {
        let doc = rustium_html::parse(html, true);
        let base = base_url(&doc, &self.url);
        let mut wanted = Vec::new();
        for n in doc.descendants(Document::ROOT) {
            let Some(e) = doc.element(n) else { continue };
            let rel = || e.attr("rel").unwrap_or("").to_ascii_lowercase();
            let link = match e.name.as_str() {
                "script" if e.attr("nomodule").is_none() => e.attr("src"),
                "link" if rel() == "stylesheet" || rel() == "modulepreload" => e.attr("href"),
                "link" if rel() == "preload" && matches!(e.attr("as"), Some("script" | "style")) => e.attr("href"),
                _ => None,
            };
            let media = e.attr("media").is_none_or(|m| {
                rustium_css::media::matches(&rustium_css::tokenizer::tokenize(m), &self.viewport)
            });
            if let Some(url) = link.filter(|l| !l.trim().is_empty() && media).and_then(|l| base.join(l).ok()) {
                wanted.push(url);
            }
        }
        for url in wanted {
            let key = url.to_string();
            if matches!(url.scheme.as_str(), "http" | "https") && !self.preloads.contains_key(&key) {
                self.preloads.insert(key.clone(), Preload::Pending(Vec::new()));
                self.request(Kind::Preload(key), url, "*/*");
            }
        }
    }

    /// Whether style sheets have arrived, so that the page can be shown.
    pub fn is_ready(&self) -> bool {
        self.pending_sheets == 0
    }
    pub fn is_idle(&self) -> bool {
        self.pending == 0 && self.background == 0
    }
    pub fn title(&self) -> String {
        self.doc.title()
    }

    /// Whether the page may load something from an address.
    pub(crate) fn may_load(&self, url: &Url) -> bool {
        // Pages from the network must not read local files.
        url.scheme != "file" || self.url.scheme == "file"
    }

    pub(crate) fn request(&mut self, kind: Kind, url: Url, accept: &str) -> bool {
        if !self.may_load(&url) {
            return false;
        }
        self.pending += 1;
        if matches!(kind, Kind::Sheet(_) | Kind::Script(_)) {
            match self.preloads.get_mut(&url.to_string()) {
                Some(Preload::Pending(waiting)) => {
                    waiting.push(kind);
                    return true;
                }
                Some(Preload::Done(r)) => {
                    let result = r.clone().map(Payload::Response);
                    self.env.fetcher.answer(Reply { load: self.load, kind, result });
                    return true;
                }
                None => {}
            }
        }
        let request = Request {
            headers: vec![("Accept".into(), accept.into())],
            referrer: Some(self.url.clone()),
            ..Default::default()
        };
        self.env.fetcher.send(Job { load: self.load, kind, url, request });
        true
    }

    pub(crate) fn request_image(&mut self, key: &str, density: f32) {
        if key.is_empty() || self.images.contains_key(key) {
            return;
        }
        self.images.insert(key.to_string(), ImageState { density, ..Default::default() });
        let accept = "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
        let sent = self.base.join(key).is_ok_and(|url| self.request(Kind::Image(key.to_string()), url, accept));
        if !sent {
            self.image_done(key, false);
        }
    }
    fn image_done(&mut self, key: &str, ok: bool) {
        let Some(i) = self.images.get_mut(key) else { return };
        i.loaded = Some(ok);
        for n in std::mem::take(&mut i.waiting) {
            self.image_event(n, ok);
        }
    }
    pub(crate) fn image_event(&mut self, n: NodeId, ok: bool) {
        self.tasks.push_back(Task::Event { target: Some(n), kind: if ok { "load" } else { "error" }, bubbles: false });
    }

    /// Chooses and requests the image of an element whose attributes changed.
    pub(crate) fn refresh_image(&mut self, n: NodeId) {
        let Some(e) = self.doc.element(n) else { return };
        let source = if e.is_html("img") {
            images::select(&self.doc, n, &self.viewport)
        } else {
            let is_image = e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
            e.attr("src").filter(|_| is_image).map(|s| images::Source { url: s.to_string(), density: 1.0 })
        };
        let differs = source.as_ref().filter(|s| e.attr("src") != Some(&s.url)).map(|s| s.url.clone());
        let is_img = e.is_html("img");
        if e.current_src != differs {
            if let Some(e) = self.doc.element_mut(n) {
                e.current_src = differs;
            }
        }
        let Some(s) = source else { return };
        self.request_image(&s.url, s.density);
        if !is_img {
            return;
        }
        match self.images.get_mut(&s.url) {
            Some(ImageState { loaded: Some(ok), .. }) => {
                let ok = *ok;
                self.image_event(n, ok);
                self.mark(Dirty::Layout);
            }
            Some(i) if !i.waiting.contains(&n) => i.waiting.push(n),
            _ => {}
        }
    }

    /// Requests background images used by the current styles.
    fn collect_backgrounds(&mut self) {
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
                urls.extend(layers.chain(content).filter(|u| !self.images.contains_key(&***u)).cloned());
            }
        }
        for u in urls {
            self.request_image(&u, 1.0);
        }
    }

    /// Handles a finished request made by this page.
    pub(crate) fn receive(&mut self, reply: Reply) {
        self.pending = self.pending.saturating_sub(1);
        match (reply.kind, reply.result) {
            (Kind::Preload(url), result) => {
                let result = match result {
                    Ok(Payload::Response(r)) => Ok(r),
                    Ok(_) => Err("unexpected kind of response".into()),
                    Err(e) => Err(e),
                };
                if let Some(Preload::Pending(waiting)) = self.preloads.insert(url, Preload::Done(result.clone())) {
                    for kind in waiting {
                        let result = result.clone().map(Payload::Response);
                        self.env.fetcher.answer(Reply { load: self.load, kind, result });
                    }
                }
            }
            (Kind::Sheet(slot), result) => {
                self.pending_sheets = self.pending_sheets.saturating_sub(1);
                let mut ok = false;
                if let Ok(Payload::Response(r)) = result {
                    let mime = mime_essence(r.content_type());
                    // Standards mode insists on the right type.
                    if mime == "text/css" || mime.is_empty() || self.quirks() {
                        let css = decode_css(&r.body, r.content_type(), None);
                        self.fill_slot(slot, &css, &r.url);
                        ok = true;
                    }
                }
                if let Some(target) = self.slots[slot].owner {
                    let kind = if ok { "load" } else { "error" };
                    self.tasks.push_back(Task::Event { target: Some(target), kind, bubbles: false });
                }
            }
            (Kind::Image(key), Ok(Payload::Image(mut b))) => {
                let density = self.images.get(&key).map_or(1.0, |i| i.density);
                b.size = (b.size.0 / density, b.size.1 / density);
                self.res.add_image(&key, b);
                self.mark(Dirty::Layout);
                self.image_done(&key, true);
            }
            (Kind::Image(key), _) => self.image_done(&key, false),
            (Kind::Font(url), result) => {
                let data = match result {
                    Ok(Payload::Font(d)) => Some(d),
                    _ => None,
                };
                self.web_fonts.receive(&url, data);
                self.mark(if self.font_units { Dirty::Style } else { Dirty::Layout });
            }
            _ => {}
        }
    }

    /// Requests the web fonts the page's text needs.
    fn collect_fonts(&mut self, restyled: bool) {
        if restyled {
            self.web_fonts.find_needed(&self.doc, &self.styles);
        }
        let missing = self.web_fonts.missing(&self.env.fonts.borrow());
        for u in missing {
            let sent = self.base.join(&u).is_ok_and(|url| self.request(Kind::Font(u.clone()), url, "*/*"));
            if !sent {
                self.web_fonts.receive(&u, None);
            }
        }
    }

    pub(crate) fn quirks(&self) -> bool {
        self.doc.quirks == rustium_dom::QuirksMode::Quirks
    }

    pub(crate) fn mark(&mut self, d: Dirty) {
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

    /// Brings styles up to date.
    pub(crate) fn restyle(&mut self) {
        if self.dirty < Dirty::Style && self.stylist.is_some() {
            return;
        }
        if self.dirty == Dirty::Sheets || self.stylist.is_none() {
            let sheets: Vec<Rc<Stylesheet>> = self.sheets();
            self.web_fonts.set_rules(&sheets, &self.viewport);
            self.stylist = Some(Stylist::new(&sheets, self.viewport, self.quirks()));
        }
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let cx = self.match_context();
        if let Some(s) = &self.stylist {
            let units = PageUnits::new(&mut fonts);
            self.styles = s.style_document(&self.doc, &cx, &units);
            self.font_units = units.used.get();
        }
        drop(fonts);
        self.collect_backgrounds();
        self.collect_fonts(true);
        self.dirty = Dirty::Layout;
    }

    pub(crate) fn match_context(&self) -> MatchContext {
        MatchContext {
            hovered: self.hovered.clone(),
            active: self.active.clone(),
            focused: self.focused,
            focus_visible: self.focus_visible,
            target: self.target,
        }
    }

    /// Brings styles and layout up to date.
    pub fn update(&mut self) {
        if self.dirty == Dirty::Clean {
            return;
        }
        self.restyle();
        self.collect_fonts(false);
        let env = self.env.clone();
        let mut fonts = env.fonts.borrow_mut();
        self.web_fonts.install(&mut fonts);
        let images = |u: &str| self.res.images.get(u).map(|b| b.size);
        let (w, h) = (self.viewport.width, self.viewport.height);
        self.layout = layout_document(&self.doc, &self.styles, &mut fonts, &images, w, h);
        drop(fonts);
        self.dirty = Dirty::Clean;
        if self.seek_fragment && self.is_ready() {
            self.seek_fragment = self.parser.is_some();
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
    pub fn id_at(&mut self, x: f32, y: f32) -> Option<String> {
        let node = self.hit(x, y).node;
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

    pub fn paint(&mut self, canvas: &mut Canvas) {
        let mut res = std::mem::take(&mut self.res);
        if let Some(l) = &self.layout {
            paint(&self.scene(l), canvas, &mut self.env.fonts.borrow_mut(), &mut res);
        }
        self.res = res;
        if let Some(r) = self.caret() {
            canvas.fill_box(&r, self.viewport.scale, [0, 0, 0, 255]);
        }
    }

    pub(crate) fn hit(&mut self, x: f32, y: f32) -> Hit {
        let mut res = std::mem::take(&mut self.res);
        let hit = self.layout.as_ref().map(|l| hit_test(&self.scene(l), x, y, &mut self.env.fonts.borrow_mut(), &mut res)).unwrap_or_default();
        self.res = res;
        hit
    }

    /// The border box of an element's first fragment, in page coordinates.
    pub(crate) fn element_rect(&self, n: NodeId) -> Option<Rect> {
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
    pub(crate) fn caret(&self) -> Option<Rect> {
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
pub(crate) fn find_fragment(f: &Fragment, n: NodeId, x: f32, y: f32) -> Option<(&Fragment, f32, f32)> {
    let (x, y) = (x + f.x, y + f.y);
    if f.node == Some(n) && !matches!(f.kind, FragmentKind::Text(_)) {
        return Some((f, x, y));
    }
    f.children.iter().find_map(|c| find_fragment(c, n, x, y))
}

/// The base URL that a document asks for, or its own address.
pub(crate) fn base_url(doc: &Document, url: &Url) -> Url {
    doc.descendants(Document::ROOT)
        .find(|&n| doc.is_html(n, "base") && doc.attr(n, "href").is_some())
        .and_then(|n| url.join(doc.attr(n, "href")?).ok())
        .unwrap_or_else(|| url.clone())
}
