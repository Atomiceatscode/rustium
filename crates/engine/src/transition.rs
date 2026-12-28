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
use rustium_dom::quick::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// The elements that show something, by the part they are: a group, a pair, an
/// old and a new picture, and what holds the groups inside of it.
type Nodes = [Option<NodeId>; 5];

/// What is known about an element at one time.
#[derive(Clone)]
struct State {
    w: f32,
    h: f32,
    /// How it got to its place, from its corner and as text.
    full: Space,
    transform: String,
    /// The declarations of the box that holds the groups inside of its own, and
    /// how far that is from the corner.
    frame: String,
    edge: (f32, f32),
    /// The other declarations that its group takes over.
    rest: String,
    backdrop: String,
}

#[derive(Clone)]
struct Part {
    name: String,
    classes: Vec<String>,
    /// The part whose group this one is in.
    up: Option<String>,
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
    /// The element it is for, if that is not the document element.
    host: Option<NodeId>,
    /// The root of the tree that shows it.
    pub root: Option<NodeId>,
    /// The page as it was, while the change is under way.
    hold: Option<Rc<Bitmap>>,
    /// The same for an element: it is shown as in its picture.
    still: bool,
    /// What the document before this one looked like.
    arrived: Option<Crossing>,
    parts: Vec<Part>,
    /// Whether this is a page and not a frame, which can be seen through.
    pub solid: bool,
    /// Whether the parts are shown.
    shown: bool,
    size: (f32, f32),
    /// The element it is for cuts off what sticks out of it.
    clips: bool,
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
    up: Option<String>,
}

/// An element with a name around others: its name, whether groups stay in it,
/// and the next one around it.
type Link = (String, bool, Option<usize>);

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
        let inner = if moved { m.then(rustium_paint::box_space(c, r)) } else { *m };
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
    /// What a picture is called.
    fn key(&self, what: &str, i: usize) -> String {
        match self.host {
            Some(h) => format!("shot:{}:{what}:{i}", h.0),
            None => format!("shot:page:{what}:{i}"),
        }
    }
    /// The elements that it shows.
    fn elsewhere(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.parts.iter().filter(|_| self.shown).filter_map(|p| Some(p.new.as_ref()?.0))
    }
}

/// The part whose group another one is in, unless that is in this one in turn.
fn container(parts: &[Part], i: usize) -> Option<usize> {
    let up = |i: usize| parts[i].up.as_ref().and_then(|u| parts.iter().position(|p| p.name == *u));
    let is_ring = std::iter::successors(up(i), |&k| up(k)).take(parts.len() + 1).any(|k| k == i);
    up(i).filter(|_| !is_ring)
}

impl Core {
    /// The elements with a name, in the order in which they are painted.
    fn named(&mut self) -> Vec<Named> {
        let host = self.transition.host;
        let html = host.or(self.doc.document_element());
        let mut out = Vec::new();
        let tree = host.map_or(self.doc.page, |h| self.doc.root(h));
        let mut links: Vec<Link> = Vec::new();
        let mut stack: Vec<(NodeId, Option<usize>)> = vec![(host.unwrap_or(self.doc.page), None)];
        while let Some((n, link)) = stack.pop() {
            // Elements can keep the names inside to themselves.
            let has = |s: &rustium_css::ComputedStyle, p: &'static str, w: &str| s.raw(p).is_some_and(|v| v.iter().any(|t| t.is_ident(w)));
            let own = |s: &rustium_css::ComputedStyle| has(s, "view-transition-scope", "all") || has(s, "contain", "view-transition");
            let apart = Some(n) != html && self.doc.scope(n).is_some() || Some(n) != html && self.styles.get(n).is_some_and(|s| !s.raw.is_empty() && own(s));
            if apart {
                continue;
            }
            let from = stack.len();
            stack.extend(self.doc.flat_children(n).iter().rev().map(|&c| (c, link)));
            let Some(s) = self.styles.get(n).filter(|s| !s.raw.is_empty() && !matches!(s.display, Display::None | Display::Contents)) else { continue };
            let Some([Token::Ident(name)]) = s.raw("view-transition-name").map(|v| &v[..]) else { continue };
            // Names are for the tree that they were given in.
            if self.doc.root(n) != tree && self.doc.attr(n, "part").is_none() || self.doc.is_overlay(self.doc.root(n)) {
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
            let group = s.raw("view-transition-group").map_or("normal".to_string(), |v| v.first().and_then(word).unwrap_or_else(|| "-".into()));
            let around = |test: &dyn Fn(&Link) -> bool| std::iter::successors(link, |&i| links[i].2).find(|&i| test(&links[i]));
            let normal = around(&|l| l.1);
            let up = match &*group.to_ascii_lowercase() {
                "-" => None,
                "normal" | "contain" => normal,
                "nearest" => link,
                _ => around(&|l| l.0 == group).or(normal),
            };
            let up = up.map(|i| links[i].0.clone());
            links.push((name.clone(), !matches!(&*group, "-" | "normal"), link));
            let own = Some(links.len() - 1);
            stack[from..].iter_mut().for_each(|c| c.1 = own);
            out.push(Named { node: n, name, classes, up });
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
        let host = self.transition.host;
        if let Some(h) = host {
            let s = self.styles.get(h).filter(|s| s.can_contain() && !s.display.is_inline_box());
            if s.is_none() || !self.in_page(h) || self.doc.document_element() == Some(h) || self.fragment_of(h).is_none() {
                return Err("box");
            }
        }
        let named = self.named();
        if self.others().flat_map(Transition::elsewhere).any(|n| named.iter().any(|m| m.node == n)) {
            return Err("taken");
        }
        let wanted: HashSet<NodeId> = named.iter().map(|n| n.node).collect();
        let Some(l) = self.layout.as_ref() else { return Ok(Vec::new()) };
        let mut found = HashMap::default();
        let (sx, sy) = self.scroll.page;
        // Where the corner is that everything is placed from.
        let mut corner = (0.0, 0.0);
        if let Some(h) = host {
            let mut own = HashMap::default();
            places(&l.children, (-sx, -sy), &Space::IDENTITY, self, &HashSet::from_iter([h]), &mut own);
            let Some(own) = own.remove(&h) else { return Err("box") };
            let r = own.rect;
            let below = rustium_paint::space_below(&own.pieces[0].0.style, &r, Space::IDENTITY);
            let (dx, dy) = self.scroll.elements.get(&h).copied().unwrap_or_default();
            for &(f, x, y) in &own.pieces {
                places(&f.children, (x - dx, y - dy), &below, self, &wanted, &mut found);
            }
            let s = &own.pieces[0].0.style;
            corner = (r.x0 + s.border(3), r.y0 + s.border(0));
            if wanted.contains(&h) {
                found.insert(h, Place { space: Space::IDENTITY, ..own });
            }
        } else {
            places(&l.children, (-sx, -sy), &Space::IDENTITY, self, &wanted, &mut found);
        }
        let mut states = Vec::new();
        let mut names = HashSet::default();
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
            let root = host.is_none() && Some(n.node) == html;
            let (w, h) = if root { size } else { (p.rect.w(), p.rect.h()) };
            let full = if root { Space::IDENTITY } else { Space::translate(-corner.0, -corner.1, 0.0).then(p.space).then(Space::translate(p.rect.x0, p.rect.y0, 0.0)) };
            let edge = if root { (0.0, 0.0) } else { (p.pieces[0].0.style.border(3), p.pieces[0].0.style.border(0)) };
            let transform = if root {
                Space::IDENTITY.text()
            } else {
                // The group is transformed around its middle.
                let (a, b) = (w / 2.0, h / 2.0);
                let m = Space::translate(-a - corner.0, -b - corner.1, 0.0).then(p.space).then(Space::translate(p.rect.x0 + a, p.rect.y0 + b, 0.0));
                m.text()
            };
            states.push((n, w, h, transform, full, edge, root));
        }
        let mut out = Vec::new();
        if let Some(s) = host.and_then(|h| self.styles.get(h)) {
            self.transition.clips |= s.overflow_x != rustium_css::style::Overflow::Visible || s.overflow_y != rustium_css::style::Overflow::Visible;
        }
        for (n, w, h, transform, full, edge, root) in states {
            let mut rest = String::new();
            for p in ["writing-mode", "direction", "text-orientation", "mix-blend-mode", "color-scheme"] {
                let _ = write!(rest, "{p}:{};", computed(self, n.node, None, p));
            }
            let backdrop = computed(self, n.node, None, "backdrop-filter");
            let mut frame = String::new();
            for p in ["border-width", "border-radius", "corner-shape"].iter().filter(|_| !root) {
                let _ = write!(frame, "{p}:{};", computed(self, n.node, None, p));
            }
            out.push((n, State { w, h, full, transform, frame, edge, rest, backdrop }));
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
            // Those of other elements go on.
            scene.hidden = self.others().flat_map(Transition::elsewhere).chain(hidden.iter().copied().filter(|&h| h != n)).chain(self.overlay_top()).collect();
            let fonts = &mut self.env.fonts.borrow_mut();
            let size = (self.viewport.width, self.viewport.height);
            if Some(n) == self.doc.document_element() {
                return rustium_paint::capture_page(&scene, size, self.transition.solid, fonts, &mut res);
            }
            let mut found = HashMap::default();
            let (sx, sy) = self.scroll.page;
            places(&l.children, (-sx, -sy), &Space::IDENTITY, self, &HashSet::from_iter([n]), &mut found);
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
        self.doc.children(self.transition.root?).first().copied()
    }
    /// The elements that are not painted at their place now.
    pub(crate) fn shown_elsewhere(&self) -> HashSet<NodeId> {
        self.transitions().flat_map(Transition::elsewhere).collect()
    }
    /// The elements that must keep their look for now, with their pictures.
    pub(crate) fn held(&self) -> HashMap<NodeId, String> {
        self.transitions().filter(|t| t.still).filter_map(|t| Some((t.host?, t.key("held", 0)))).collect()
    }

    /// All view transitions of the page.
    pub(crate) fn transitions(&self) -> impl Iterator<Item = &Transition> {
        std::iter::once(&self.transition).chain(&self.scoped)
    }
    /// The ones that are not the current one.
    fn others(&self) -> impl Iterator<Item = &Transition> {
        self.scoped.iter()
    }
    /// Whether some view transition wants the next frame.
    pub(crate) fn is_crossing(&self) -> bool {
        self.transitions().any(|t| t.on)
    }
    /// Makes the transition of an element the current one for a while. That of
    /// the document takes its place.
    pub(crate) fn with_scope<T>(&mut self, scope: Option<NodeId>, f: impl FnOnce(&mut Core) -> T) -> Option<T> {
        if scope.is_none() {
            return Some(f(self));
        }
        let i = self.scoped.iter().position(|t| t.host == scope)?;
        std::mem::swap(&mut self.transition, &mut self.scoped[i]);
        let r = f(self);
        std::mem::swap(&mut self.transition, &mut self.scoped[i]);
        Some(r)
    }
    /// The same for an element that may be the document element.
    pub(crate) fn at_scope<T>(&mut self, n: NodeId, f: impl FnOnce(&mut Core) -> T) -> Option<T> {
        self.with_scope(Some(n).filter(|&n| self.doc.document_element() != Some(n)), f)
    }
    /// An element gets a transition, or other types for the one it has.
    pub(crate) fn start_scope(&mut self, host: NodeId, types: Vec<Rc<str>>) {
        match self.doc.scopes.iter_mut().find(|s| s.host == host) {
            Some(s) => s.types = types,
            None => self.doc.scopes.push(rustium_dom::Scope { host, overlay: None, types, size: None }),
        }
        if !self.scoped.iter().any(|t| t.host == Some(host)) {
            self.scoped.push(Transition { host: Some(host), ..Default::default() });
        }
        self.relayout();
    }
    pub(crate) fn end_scope(&mut self, host: NodeId) {
        self.doc.scopes.retain(|s| s.host != host);
        self.scoped.retain(|t| t.host != Some(host));
        self.relayout();
    }
    fn set_scope_size(&mut self, size: Option<(f32, f32)>) {
        let host = self.transition.host;
        if let Some(s) = self.doc.scopes.iter_mut().find(|s| Some(s.host) == host) {
            s.size = size;
            self.relayout();
        }
    }
    /// The boxes are different although no style is.
    fn relayout(&mut self) {
        self.mark(Dirty::Layout);
    }
    fn set_overlay(&mut self, root: Option<NodeId>) {
        self.transition.root = root;
        let host = self.transition.host;
        match self.doc.scopes.iter_mut().find(|s| Some(s.host) == host) {
            Some(s) => s.overlay = root,
            None if host.is_none() => self.doc.overlay = root,
            None => {}
        }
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
            self.shoot(n.node, &self.transition.key("old", i), &hidden);
            self.transition.parts.push(Part { name: n.name, classes: n.classes, old: Some(state), new: None, up: n.up, nodes: [None; 5] });
        }
        if let Some(h) = self.transition.host {
            self.shoot(h, &self.transition.key("held", 0), &HashSet::default());
            self.transition.still = true;
            self.set_scope_size(self.content_size(h));
            return Ok(());
        }
        let k = if self.is_huge() { 0.0 } else { self.viewport.scale };
        let mut canvas = Canvas::new((size.0 * k).round().max(1.0) as i32, (size.1 * k).round().max(1.0) as i32);
        if self.transition.solid { self.paint(&mut canvas) } else { self.paint_over(&mut canvas) }
        let (w, h) = (canvas.width as u32, canvas.height as u32);
        self.transition.hold = Some(Rc::new(Bitmap { width: w, height: h, size, pixels: std::mem::take(&mut canvas.pixels), vector: None, turned: 0, exact: None, wide: None }));
        Ok(())
    }
    /// Whether pictures of the page would take too much memory.
    fn is_huge(&self) -> bool {
        self.viewport.width * self.viewport.height * self.viewport.scale.powi(2) > 1e8
    }
    pub(crate) fn let_page_go(&mut self) {
        self.transition.hold = None;
        self.transition.still = false;
        self.set_scope_size(None);
    }
    /// Puts the page as it was on a canvas, if it must not change now.
    pub(crate) fn paint_held(&self, canvas: &mut Canvas) -> bool {
        let before = self.transition.arrived.as_ref().map(|a| &a.last);
        let Some(b) = self.transition.hold.as_ref().or(before).filter(|b| (b.width as i32, b.height as i32) == (canvas.width, canvas.height)) else { return false };
        canvas.pixels.copy_from_slice(&b.pixels);
        canvas.stop_recording();
        true
    }

    /// After the change: finds the new elements and shows both.
    pub(crate) fn show_transition(&mut self) -> Result<(), &'static str> {
        self.update();
        if self.transition.host.is_none() && self.transition.size != (self.viewport.width, self.viewport.height) {
            return Err("size");
        }
        for (n, state) in self.capturable()? {
            let parts = &mut self.transition.parts;
            match parts.iter_mut().find(|p| p.name == n.name) {
                Some(p) => (p.new, p.classes, p.up) = (Some((n.node, state)), n.classes, n.up),
                None => parts.push(Part { name: n.name, classes: n.classes, old: None, new: Some((n.node, state)), up: n.up, nodes: [None; 5] }),
            }
        }
        self.transition.shown = true;
        self.build_overlay();
        if let Some(top) = self.overlay_top().filter(|_| self.transition.host.is_none()) {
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
        let Some(host) = self.transition.host.or(self.doc.document_element()) else { return };
        let root = self.doc.make_overlay(host);
        self.set_overlay(Some(root));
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
        let by = self.transition.host.map_or(String::new(), |h| h.0.to_string());
        let key = |what: &str, i: usize| self.transition.key(what, i);
        // Groups come after those that they are in.
        let ups: Vec<Option<usize>> = (0..parts.len()).map(|i| container(&parts, i)).collect();
        let mut order: Vec<usize> = (0..parts.len()).filter(|_| shown).collect();
        order.sort_by_key(|&i| std::iter::successors(ups[i], |&k| ups[k]).count());
        for i in order {
            let mut inside = top;
            if let Some(k) = ups[i] {
                let up = parts[k].clone();
                if up.nodes[4].is_none() {
                    parts[k].nodes[4] = up.nodes[0].map(|g| add(g, 5, format!("c{by}-{k}"), Some(&up), None));
                }
                inside = parts[k].nodes[4].unwrap_or(top);
            }
            let p = &mut parts[i];
            let group = add(inside, 1, format!("g{by}-{i}"), Some(p), None);
            let pair = add(group, 2, format!("p{by}-{i}"), Some(p), None);
            let old = p.old.is_some().then(|| add(pair, 3, format!("o{by}-{i}"), Some(p), Some(key("old", i))));
            let new = p.new.is_some().then(|| add(pair, 4, format!("n{by}-{i}"), Some(p), Some(key("new", i))));
            p.nodes = [Some(group), Some(pair), old, new, None];
        }
        self.transition.parts = parts;
        self.transition.css.clear();
        self.mark(Dirty::Sheets);
    }

    /// Writes the style sheet, and tells the pictures how large they are.
    fn restyle_transition(&mut self) {
        let mut css = String::new();
        let mut sizes = Vec::new();
        let by = self.transition.host.map_or(String::new(), |h| h.0.to_string());
        if self.transition.clips {
            css += "[kind=view-transition-group-children]{overflow:clip}";
        }
        let parts = &self.transition.parts;
        for (i, p) in parts.iter().enumerate() {
            let now = p.new.as_ref().map(|n| &n.1).or(p.old.as_ref());
            // Those inside of other groups are placed from there.
            let up = container(parts, i).map(|k| &parts[k]);
            let place = |s: &State, new: bool| {
                let (a, b) = (up.and_then(|u| Some(&u.new.as_ref()?.1)), up.and_then(|u| u.old.as_ref()));
                let around = if new { a.or(b) } else { b.or(a) };
                let Some((u, back)) = around.and_then(|u| Some((u, u.full.inverse()?))) else { return s.transform.clone() };
                let (x, y) = (s.w / 2.0, s.h / 2.0);
                let m = Space::translate(-x - u.edge.0, -y - u.edge.1, 0.0).then(back).then(s.full).then(Space::translate(x, y, 0.0));
                m.text()
            };
            if let (Some(s), Some(_)) = (now, p.nodes[4]) {
                let _ = write!(css, "#c{by}-{i}{{{}", s.frame);
                if let (Some(o), Some(_)) = (&p.old, &p.new) {
                    let anim = escape(&format!("-ua-view-transition-group-children-anim-{}{by}", p.name));
                    let _ = write!(css, "animation-name:{anim}}}@keyframes {anim}{{from{{{}}}", o.frame);
                }
                css += "}";
            }
            if let Some(s) = now {
                let _ = write!(css, "#g{by}-{i}{{width:{}px;height:{}px;transform:{};{}backdrop-filter:{};", s.w, s.h, place(s, p.new.is_some()), s.rest, s.backdrop);
            }
            if let (Some(o), Some(_)) = (&p.old, &p.new) {
                let anim = escape(&format!("-ua-view-transition-group-anim-{}{by}", p.name));
                let _ = write!(css, "animation-name:{anim}}}@keyframes {anim}{{from{{width:{}px;height:{}px;transform:{};backdrop-filter:{}}}}}", o.w, o.h, place(o, false), o.backdrop);
                let _ = write!(css, "#p{by}-{i}{{isolation:isolate}}");
                let _ = write!(css, "#o{by}-{i}{{animation-name:-ua-view-transition-fade-out,-ua-mix-blend-mode-plus-lighter}}");
                let _ = write!(css, "#n{by}-{i}{{animation-name:-ua-view-transition-fade-in,-ua-mix-blend-mode-plus-lighter}}");
            } else if now.is_some() {
                css += "}";
                let _ = if p.old.is_some() { write!(css, "#o{by}-{i}{{animation-name:-ua-view-transition-fade-out}}") } else { write!(css, "#n{by}-{i}{{animation-name:-ua-view-transition-fade-in}}") };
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
        if self.transition.host.is_none() && self.transition.size != (self.viewport.width, self.viewport.height) {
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
        // What is inside of others comes first.
        let mut hosts: Vec<NodeId> = self.scoped.iter().filter_map(|t| t.host).collect();
        hosts.sort_by_key(|&h| std::cmp::Reverse(std::iter::successors(Some(h), |&n| self.doc.flat_parent(n)).count()));
        for h in hosts {
            self.with_scope(Some(h), Core::shoot_own);
        }
        self.shoot_own();
    }
    fn shoot_own(&mut self) {
        if !self.transition.shown {
            return;
        }
        let hidden = self.transition.elsewhere().collect();
        let all: Vec<(usize, NodeId)> = self.transition.parts.iter().enumerate().filter_map(|(i, p)| Some((i, p.new.as_ref()?.0))).collect();
        for (i, n) in all {
            self.shoot(n, &self.transition.key("new", i), &hidden);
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
        let keys = (0..parts.len()).map(|i| self.transition.key("old", i));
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
        self.set_overlay(None);
        self.set_scope_size(None);
        let own = self.transition.host.map_or("shot:page:".to_string(), |h| format!("shot:{}:", h.0));
        self.transition = Transition { solid: self.transition.solid, host: self.transition.host, ..Default::default() };
        self.res.shots.retain(|k, _| !k.starts_with(&own));
        self.res.images.retain(|k, _| !k.starts_with(&own));
    }

    /// The element that a pseudo-element of the document element stands for.
    /// `asked` is for scripts that want its style, even if there is none.
    pub(crate) fn transition_node(&mut self, kind: usize, name: Option<&str>, asked: bool) -> Option<NodeId> {
        if kind > 5 {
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
            let mut up = self.doc.children(self.transition.root?).last().copied()?;
            let mut nodes = [None; 5];
            let limbo = up;
            for kind in 1..6 {
                if kind == 5 {
                    up = nodes[0].unwrap_or(limbo);
                }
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
        let Some(top) = self.transition.root else { return false };
        let m = &self.motion;
        m.targets().filter(|t| self.doc.root(t.0) == top).flat_map(|t| m.of(*t)).any(|id| m.state(id) != "finished" && m.state(id) != "idle")
    }
}
