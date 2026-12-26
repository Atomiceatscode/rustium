//! View transitions (CSS View Transitions 1 and 2): pictures of elements from
//! before a change of the page, and what shows them together with the
//! elements of afterwards. That is a tree of the engine beside the contents
//! of the document element, with a style sheet of its own.

use crate::core::{Core, Dirty};
use crate::js::css::computed;
use rustium_css::cssom::escape;
use rustium_css::effects::ROOT_NAME;
use rustium_css::selector::{TRANSITION, TRANSITIONS, TRANSITION_GAP};
use rustium_css::tokenizer::Token;
use rustium_css::style::Display;
use rustium_css::Stylesheet;
use rustium_dom::{Attribute, Namespace, NodeId};
use rustium_layout::{Fragment, FragmentKind};
use rustium_paint::{Bitmap, Canvas, Rect, Space};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// The elements that show something, by the part they are: a group, a pair, an
/// old and a new picture.
type Nodes = [Option<NodeId>; 4];

/// What is known about an element at one time.
#[derive(Clone)]
struct State {
    w: f32,
    h: f32,
    /// How it got to its place, as text.
    transform: String,
    /// The other declarations that its group takes over.
    rest: String,
    backdrop: String,
}

#[derive(Clone)]
struct Part {
    name: String,
    classes: Vec<String>,
    old: Option<State>,
    new: Option<(NodeId, State)>,
    nodes: Nodes,
}

/// What a document leaves for the next one.
pub struct Crossing {
    parts: Vec<Part>,
    size: (f32, f32),
    shots: Vec<(String, Rc<Bitmap>, Rect)>,
    last: Rc<Bitmap>,
    pub(crate) origin: String,
}

/// The view transition of a page, and what only wants to know how one looks.
#[derive(Default)]
pub(crate) struct Transition {
    /// Scripts wait for the next frame because of one.
    pub on: bool,
    /// The page as it was, while the change is under way.
    hold: Option<Rc<Bitmap>>,
    /// What the document before this one looked like.
    arrived: Option<Crossing>,
    parts: Vec<Part>,
    /// Whether this is a page and not a frame, which can be seen through.
    pub solid: bool,
    /// Whether the parts are shown.
    shown: bool,
    size: (f32, f32),
    /// What stands for the parts that there are not, which still have a style.
    limbo: HashMap<String, Nodes>,
    css: String,
    pub sheet: Rc<Stylesheet>,
}

/// An element with a name that a transition can show.
struct Named {
    node: NodeId,
    name: String,
    classes: Vec<String>,
}

/// Where the boxes of an element are.
struct Place<'a> {
    pieces: Vec<(&'a Fragment, f32, f32)>,
    rect: Rect,
    space: Space,
}

fn places<'a>(children: &'a [Fragment], (x, y): (f32, f32), m: &Space, core: &Core, wanted: &HashSet<NodeId>, out: &mut HashMap<NodeId, Place<'a>>) {
    for c in children {
        let (x, y) = if c.fixed { (c.x, c.y) } else { (x + c.x, y + c.y) };
        if matches!(c.kind, FragmentKind::Text(_) | FragmentKind::Shape(_)) {
            continue;
        }
        let r = Rect::new(x, y, c.w, c.h);
        let moved = c.style.is_transformed() && !matches!(c.kind, FragmentKind::Inline { .. });
        let inner = if moved { m.then(rustium_paint::transform_space(&c.style, r)) } else { *m };
        if let Some(n) = c.node.filter(|n| wanted.contains(n)) {
            let p = out.entry(n).or_insert(Place { pieces: Vec::new(), rect: r, space: inner });
            p.pieces.push((c, x, y));
            p.rect = Rect { x0: p.rect.x0.min(r.x0), y0: p.rect.y0.min(r.y0), x1: p.rect.x1.max(r.x1), y1: p.rect.y1.max(r.y1) };
        }
        let scrolled = c.node.and_then(|n| core.scroll.elements.get(&n)).copied().unwrap_or_default();
        let below = if inner != Space::IDENTITY || !c.style.raw.is_empty() { rustium_paint::space_below(&c.style, &r, inner) } else { inner };
        places(&c.children, (x - scrolled.0, y - scrolled.1), &below, core, wanted, out);
    }
}

impl Transition {
    /// Whether nothing on the page may change its look for now.
    pub fn holds(&self) -> bool {
        self.hold.is_some()
    }
}

impl Core {
    /// The elements with a name, in the order in which they are painted.
    fn named(&mut self) -> Vec<Named> {
        let html = self.doc.document_element();
        let mut out = Vec::new();
        for n in self.doc.flat_descendants(self.doc.page) {
            let Some(s) = self.styles.get(n).filter(|s| !s.raw.is_empty() && !matches!(s.display, Display::None | Display::Contents)) else { continue };
            let Some([Token::Ident(name)]) = s.raw("view-transition-name").map(|v| &v[..]) else { continue };
            // Names are for the tree that they were given in.
            if self.doc.root(n) != self.doc.page && self.doc.attr(n, "part").is_none() || self.doc.overlay == Some(self.doc.root(n)) {
                continue;
            }
            let id = self.doc.attr(n, "id").filter(|i| !i.is_empty());
            let name = match &**name {
                w if w.eq_ignore_ascii_case("none") => continue,
                ROOT_NAME => "root".to_string(),
                w if w.eq_ignore_ascii_case("auto") && id.is_some() => format!("-ua-auto-id-{}", id.unwrap_or_default()),
                w if w.eq_ignore_ascii_case("auto") || w.eq_ignore_ascii_case("match-element") => format!("-ua-auto-{}", n.0),
                w => w.to_string(),
            };
            let word = |t: &Token| if let Token::Ident(w) = t { Some(w.to_string()).filter(|w| !w.eq_ignore_ascii_case("none")) } else { None };
            let classes = s.raw("view-transition-class").map_or(Vec::new(), |v| v.iter().filter_map(word).collect());
            out.push(Named { node: n, name, classes });
        }
        if out.len() > 1 {
            let mut res = std::mem::take(&mut self.res);
            let order = self.layout.as_ref().map(|l| rustium_paint::paint_order(self.scene(l), &mut self.env.fonts.borrow_mut(), &mut res)).unwrap_or_default();
            self.res = res;
            let at: HashMap<NodeId, usize> = order.into_iter().enumerate().map(|(i, n)| (n, i)).collect();
            out.sort_by_key(|n| if Some(n.node) == html { 0 } else { at.get(&n.node).map_or(usize::MAX, |i| i + 1) });
        }
        out
    }

    /// The elements to show with their boxes, or what is wrong.
    fn capturable(&mut self) -> Result<Vec<(Named, State)>, &'static str> {
        let named = self.named();
        let wanted: HashSet<NodeId> = named.iter().map(|n| n.node).collect();
        let Some(l) = self.layout.as_ref() else { return Ok(Vec::new()) };
        let mut found = HashMap::new();
        let (sx, sy) = self.scroll.page;
        places(&l.children, (-sx, -sy), &Space::IDENTITY, self, &wanted, &mut found);
        let mut states = Vec::new();
        let mut names = HashSet::new();
        let html = self.doc.document_element();
        let size = (self.viewport.width, self.viewport.height);
        for n in named {
            let Some(p) = found.get(&n.node) else { continue };
            // What is broken into pieces is left out.
            if p.pieces.len() > 1 && !matches!(p.pieces[0].0.kind, FragmentKind::Inline { .. }) {
                continue;
            }
            if !names.insert(n.name.clone()) {
                return Err("duplicate");
            }
            let root = Some(n.node) == html;
            let (w, h) = if root { size } else { (p.rect.w(), p.rect.h()) };
            let transform = if root {
                Space::IDENTITY.text()
            } else {
                // The group is transformed around its middle.
                let (a, b) = (w / 2.0, h / 2.0);
                let m = Space::translate(-a, -b, 0.0).then(p.space).then(Space::translate(p.rect.x0 + a, p.rect.y0 + b, 0.0));
                m.text()
            };
            states.push((n, w, h, transform));
        }
        let mut out = Vec::new();
        for (n, w, h, transform) in states {
            let mut rest = String::new();
            for p in ["writing-mode", "direction", "text-orientation", "mix-blend-mode", "color-scheme"] {
                let _ = write!(rest, "{p}:{};", computed(self, n.node, None, p));
            }
            let backdrop = computed(self, n.node, None, "backdrop-filter");
            out.push((n, State { w, h, transform, rest, backdrop }));
        }
        Ok(out)
    }

    /// Makes a picture of an element.
    fn shoot(&mut self, n: NodeId, key: &str, hidden: &HashSet<NodeId>) {
        if self.is_huge() {
            return;
        }
        let mut res = std::mem::take(&mut self.res);
        let shot = self.layout.as_ref().and_then(|l| {
            let mut scene = self.scene(l);
            scene.hidden = hidden.iter().copied().filter(|&h| h != n).chain(self.overlay_top()).collect();
            let fonts = &mut self.env.fonts.borrow_mut();
            let size = (self.viewport.width, self.viewport.height);
            if Some(n) == self.doc.document_element() {
                return rustium_paint::capture_page(&scene, size, self.transition.solid, fonts, &mut res);
            }
            let mut found = HashMap::new();
            let (sx, sy) = self.scroll.page;
            places(&l.children, (-sx, -sy), &Space::IDENTITY, self, &HashSet::from([n]), &mut found);
            let p = found.remove(&n)?;
            let (dx, dy) = (p.rect.x0, p.rect.y0);
            let pieces: Vec<_> = p.pieces.into_iter().map(|(f, x, y)| (f, x - dx, y - dy)).collect();
            // Its pixels are where they are on the page, if it is upright.
            let corner = p.space.projection().bounds(&Rect::new(dx, dy, 0.0, 0.0));
            let k = self.viewport.scale;
            let part = |v: f32| (v * k).rem_euclid(1.0) / k;
            // Only what is near the window can come into view.
            let seen = Rect::new(0.0, 0.0, size.0, size.1).inset(-size.1, -size.0, -size.1, -size.0);
            let seen = p.space.projection().invert().map_or(seen, |i| i.bounds(&seen));
            let most = Rect { x0: seen.x0 - dx, y0: seen.y0 - dy, x1: (seen.x1 - dx).min(seen.x0 - dx + 6000.0), y1: (seen.y1 - dy).min(seen.y0 - dy + 6000.0) };
            rustium_paint::capture(&scene, n, &pieces, (dx, dy), (part(corner.x0), part(corner.y0)), &most, fonts, &mut res)
        });
        if let Some((b, r)) = shot {
            res.shots.insert(key.to_string(), r);
            res.set_canvas(key, b);
        } else {
            res.shots.remove(key);
            res.images.remove(key);
        }
        self.res = res;
    }

    fn overlay_top(&self) -> Option<NodeId> {
        self.doc.children(self.doc.overlay?).first().copied()
    }
    /// The elements that are not painted at their place now.
    pub(crate) fn shown_elsewhere(&self) -> HashSet<NodeId> {
        self.transition.parts.iter().filter(|_| self.transition.shown).filter_map(|p| Some(p.new.as_ref()?.0)).collect()
    }

    /// Before a change: keeps the look of the page and its named elements.
    pub(crate) fn hold_page(&mut self) -> Result<(), &'static str> {
        self.end_transition();
        self.update();
        let size = (self.viewport.width, self.viewport.height);
        let all = self.capturable()?;
        self.transition.on = true;
        self.transition.size = size;
        let hidden = all.iter().map(|a| a.0.node).collect();
        for (i, (n, state)) in all.into_iter().enumerate() {
            self.shoot(n.node, &format!("shot:old:{i}"), &hidden);
            self.transition.parts.push(Part { name: n.name, classes: n.classes, old: Some(state), new: None, nodes: [None; 4] });
        }
        let k = if self.is_huge() { 0.0 } else { self.viewport.scale };
        let mut canvas = Canvas::new((size.0 * k).round().max(1.0) as i32, (size.1 * k).round().max(1.0) as i32);
        if self.transition.solid { self.paint(&mut canvas) } else { self.paint_over(&mut canvas) }
        let (w, h) = (canvas.width as u32, canvas.height as u32);
        self.transition.hold = Some(Rc::new(Bitmap { width: w, height: h, size, pixels: canvas.pixels, vector: None, turned: 0, exact: None, wide: None }));
        Ok(())
    }
    /// Whether pictures of the page would take too much memory.
    fn is_huge(&self) -> bool {
        self.viewport.width * self.viewport.height * self.viewport.scale.powi(2) > 1e8
    }
    pub(crate) fn let_page_go(&mut self) {
        self.transition.hold = None;
    }
    /// Puts the page as it was on a canvas, if it must not change now.
    pub(crate) fn paint_held(&self, canvas: &mut Canvas) -> bool {
        let before = self.transition.arrived.as_ref().map(|a| &a.last);
        let Some(b) = self.transition.hold.as_ref().or(before).filter(|b| (b.width as i32, b.height as i32) == (canvas.width, canvas.height)) else { return false };
        canvas.pixels.copy_from_slice(&b.pixels);
        true
    }

    /// After the change: finds the new elements and shows both.
    pub(crate) fn show_transition(&mut self) -> Result<(), &'static str> {
        self.update();
        if self.transition.size != (self.viewport.width, self.viewport.height) {
            return Err("size");
        }
        for (n, state) in self.capturable()? {
            let parts = &mut self.transition.parts;
            match parts.iter_mut().find(|p| p.name == n.name) {
                Some(p) => (p.new, p.classes) = (Some((n.node, state)), n.classes),
                None => parts.push(Part { name: n.name, classes: n.classes, old: None, new: Some((n.node, state)), nodes: [None; 4] }),
            }
        }
        self.transition.shown = true;
        self.build_overlay();
        if let Some(top) = self.overlay_top() {
            self.doc.set_layer(top, 1);
        }
        self.restyle_transition();
        self.update();
        Ok(())
    }

    /// Makes the tree for all parts.
    fn build_overlay(&mut self) {
        if let Some(old) = self.overlay_top() {
            self.doc.set_layer(old, 0);
        }
        let Some(root) = self.doc.make_overlay() else { return };
        self.transition.limbo.clear();
        let mut parts = std::mem::take(&mut self.transition.parts);
        let mut add = |parent, kind: usize, id: String, p: Option<&Part>, key: Option<String>| {
            let mut attrs = vec![Attribute::new("part", TRANSITION), Attribute::new("kind", TRANSITIONS[kind]), Attribute::new("id", &*id)];
            if let Some(p) = p {
                attrs.push(Attribute::new("name", &*p.name));
                attrs.push(Attribute::new("classes", &*p.classes.join(&TRANSITION_GAP.to_string())));
            }
            let shot = key.is_some();
            attrs.extend(key.map(|k| Attribute::new("key", &*k)));
            let n = self.doc.create_element(Namespace::Html, if shot { "x-rustium-shot" } else { "div" }, attrs);
            self.doc.append(parent, n);
            n
        };
        let top = add(root, 0, "top".into(), None, None);
        add(root, 1, "limbo".into(), None, None);
        let shown = self.transition.shown;
        for (i, p) in parts.iter_mut().enumerate().filter(|_| shown) {
            let group = add(top, 1, format!("g{i}"), Some(p), None);
            let pair = add(group, 2, format!("p{i}"), Some(p), None);
            let old = p.old.is_some().then(|| add(pair, 3, format!("o{i}"), Some(p), Some(format!("shot:old:{i}"))));
            let new = p.new.is_some().then(|| add(pair, 4, format!("n{i}"), Some(p), Some(format!("shot:new:{i}"))));
            p.nodes = [Some(group), Some(pair), old, new];
        }
        self.transition.parts = parts;
        self.transition.css.clear();
        self.mark(Dirty::Sheets);
    }

    /// Writes the style sheet, and tells the pictures how large they are.
    fn restyle_transition(&mut self) {
        let mut css = String::new();
        let mut sizes = Vec::new();
        for (i, p) in self.transition.parts.iter().enumerate() {
            let now = p.new.as_ref().map(|n| &n.1).or(p.old.as_ref());
            if let Some(s) = now {
                let _ = write!(css, "#g{i}{{width:{}px;height:{}px;transform:{};{}backdrop-filter:{};", s.w, s.h, s.transform, s.rest, s.backdrop);
            }
            if let (Some(o), Some(_)) = (&p.old, &p.new) {
                let anim = escape(&format!("-ua-view-transition-group-anim-{}", p.name));
                let _ = write!(css, "animation-name:{anim}}}@keyframes {anim}{{from{{width:{}px;height:{}px;transform:{};backdrop-filter:{}}}}}", o.w, o.h, o.transform, o.backdrop);
                let _ = write!(css, "#p{i}{{isolation:isolate}}");
                let _ = write!(css, "#o{i}{{animation-name:-ua-view-transition-fade-out,-ua-mix-blend-mode-plus-lighter}}");
                let _ = write!(css, "#n{i}{{animation-name:-ua-view-transition-fade-in,-ua-mix-blend-mode-plus-lighter}}");
            } else if now.is_some() {
                css += "}";
                let _ = if p.old.is_some() { write!(css, "#o{i}{{animation-name:-ua-view-transition-fade-out}}") } else { write!(css, "#n{i}{{animation-name:-ua-view-transition-fade-in}}") };
            }
            for (n, s) in [(p.nodes[2], p.old.as_ref()), (p.nodes[3], p.new.as_ref().map(|n| &n.1))] {
                sizes.extend(n.zip(s).map(|(n, s)| (n, s.w, s.h)));
            }
        }
        for (n, w, h) in sizes {
            for (name, v) in [("width", w), ("height", h)] {
                let v = v.to_string();
                if self.doc.attr(n, name) != Some(&v) {
                    self.doc.set_attr(n, name, &v);
                    self.mark(Dirty::Style);
                }
            }
        }
        if css != self.transition.css {
            self.transition.sheet = Rc::new(Stylesheet::parse(&css));
            self.transition.css = css;
            self.mark(Dirty::Sheets);
        }
    }

    /// Follows the elements that are shown for another frame. Returns what is
    /// wrong if that cannot go on.
    pub(crate) fn follow_transition(&mut self) -> Result<(), &'static str> {
        self.update();
        if !self.transition.shown {
            return Ok(());
        }
        if self.transition.size != (self.viewport.width, self.viewport.height) {
            return Err("size");
        }
        let mut now: HashMap<NodeId, State> = self.capturable()?.into_iter().map(|(n, s)| (n.node, s)).collect();
        let mut lost = false;
        for p in &mut self.transition.parts {
            if let Some((n, s)) = &mut p.new {
                match now.remove(n) {
                    Some(state) => *s = state,
                    None => lost = true,
                }
            }
        }
        if lost {
            return Err("gone");
        }
        self.restyle_transition();
        self.update();
        Ok(())
    }

    /// Paints the new elements for a frame.
    pub(crate) fn shoot_new(&mut self) {
        if !self.transition.shown {
            return;
        }
        let hidden = self.shown_elsewhere();
        let all: Vec<(usize, NodeId)> = self.transition.parts.iter().enumerate().filter_map(|(i, p)| Some((i, p.new.as_ref()?.0))).collect();
        for (i, n) in all {
            self.shoot(n, &format!("shot:new:{i}"), &hidden);
        }
    }

    /// The types of the transition that this document wants when it comes or
    /// goes, if it wants one.
    pub(crate) fn crossing(&self) -> Option<Vec<String>> {
        let sheets = self.sheets();
        let all = rustium_css::cascade::by_layer(&sheets, &self.viewport, |s| &s.crossings, |c| &c.layer);
        let last = all.into_iter().rfind(|c| c.media.iter().all(|m| rustium_css::media::matches(m, &self.viewport)))?;
        (last.navigation == Some(true)).then(|| last.types.iter().flatten().map(|t| t.to_string()).collect())
    }
    /// What the next document needs to go on from here.
    pub(crate) fn cross(&mut self) -> Option<Crossing> {
        let last = self.transition.hold.clone()?;
        let parts = std::mem::take(&mut self.transition.parts);
        let keys = (0..parts.len()).map(|i| format!("shot:old:{i}"));
        let shots = keys.filter_map(|k| Some((k.clone(), self.res.images.get(&k)?.clone(), *self.res.shots.get(&k)?))).collect();
        Some(Crossing { parts, size: self.transition.size, shots, last, origin: self.origin.clone() })
    }
    /// The document comes after one that left this. It goes on once the
    /// document can be seen.
    pub(crate) fn arrive(&mut self, c: Crossing) {
        if c.origin == self.origin {
            self.transition.arrived = Some(c);
        }
    }
    /// Now it can. Returns the types if there is a transition.
    pub(crate) fn uncover(&mut self) -> Option<Vec<String>> {
        let c = self.transition.arrived.take()?;
        let types = self.crossing()?;
        self.end_transition();
        self.transition.parts = c.parts;
        self.transition.size = c.size;
        for (k, b, r) in c.shots {
            self.res.shots.insert(k.clone(), r);
            self.res.images.insert(k, b);
        }
        Some(types)
    }

    /// Takes everything away again.
    pub(crate) fn end_transition(&mut self) {
        if let Some(top) = self.overlay_top() {
            self.doc.set_layer(top, 0);
            self.mark(Dirty::Sheets);
        }
        self.doc.overlay = None;
        self.transition = Transition { solid: self.transition.solid, ..Default::default() };
        self.res.shots.clear();
        self.res.images.retain(|k, _| !k.starts_with("shot:"));
    }

    /// The element that a pseudo-element of the document element stands for.
    /// `asked` is for scripts that want its style, even if there is none.
    pub(crate) fn transition_node(&mut self, kind: usize, name: Option<&str>, asked: bool) -> Option<NodeId> {
        if kind > 4 {
            return None;
        }
        if self.transition.shown {
            let part = self.transition.parts.iter().find(|p| Some(&*p.name) == name);
            let found = if kind == 0 { self.overlay_top() } else { part.and_then(|p| p.nodes[kind - 1]) };
            if found.is_some() {
                return found;
            }
        }
        if !asked {
            return None;
        }
        if self.overlay_top().is_none() {
            self.build_overlay();
            self.restyle_transition();
        }
        if kind == 0 {
            return self.overlay_top();
        }
        let name = name?;
        if !self.transition.limbo.contains_key(name) {
            let mut up = self.doc.children(self.doc.overlay?).last().copied()?;
            let mut nodes = [None; 4];
            for kind in 1..5 {
                let attrs = [("part", TRANSITION), ("kind", TRANSITIONS[kind]), ("name", name), ("classes", "")];
                let n = self.doc.create_element(Namespace::Html, "div", attrs.iter().map(|a| Attribute::new(a.0, a.1)).collect());
                self.doc.append(up, n);
                nodes[kind - 1] = Some(n);
                if kind < 3 {
                    up = n;
                }
            }
            self.transition.limbo.insert(name.to_string(), nodes);
            self.mark(Dirty::Style);
        }
        self.transition.limbo.get(name)?[kind - 1]
    }

    /// The document element and the name of the pseudo-element, for the
    /// elements that one stands for.
    pub(crate) fn transition_name(&self, n: NodeId) -> Option<(NodeId, String)> {
        if self.doc.attr(n, "part") != Some(TRANSITION) {
            return None;
        }
        let host = self.doc.shadow(self.doc.root(n))?.host;
        let kind = self.doc.attr(n, "kind")?;
        Some((host, match self.doc.attr(n, "name") {
            Some(name) => format!("::{kind}({})", escape(name)),
            None => format!("::{kind}"),
        }))
    }
    /// Whether an animation of the transition is not over yet.
    pub(crate) fn is_transition_moving(&self) -> bool {
        let Some(top) = self.doc.overlay else { return false };
        let m = &self.motion;
        m.targets().filter(|t| self.doc.root(t.0) == top).flat_map(|t| m.of(*t)).any(|id| m.state(id) != "finished" && m.state(id) != "idle")
    }
}
