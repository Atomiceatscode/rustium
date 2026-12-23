//! The `@font-face` fonts of a page: which ones its text needs, and their data.

use rustium_css::parser::{FontFace, FontSource};
use rustium_css::{media, PseudoElement, QuickMap, StyleTree, Stylesheet, Viewport};
use rustium_dom::{Document, NodeData, NodeId};
use rustium_layout::{face_distance, FontContext, WebFont, WebFontSource};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

enum State {
    Loading,
    Failed,
    Loaded(Rc<[u8]>),
}

#[derive(Default)]
pub struct PageFonts {
    rules: Vec<Rule>,
    files: HashMap<String, State>,
    /// What layout uses, and a number that changes along with it.
    active: Vec<Rc<WebFont>>,
    version: u64,
    stale: bool,
}

struct Rule {
    face: FontFace,
    needed: bool,
}

/// What a rule can be drawn with right now.
enum Choice<'a> {
    Request(&'a str),
    Wait,
    Local(&'a Rc<str>),
    File(&'a Rc<str>, &'a Rc<[u8]>),
    Nothing,
}

impl PageFonts {
    pub fn set_rules(&mut self, sheets: &[Rc<Stylesheet>], viewport: &Viewport) {
        let active = sheets
            .iter()
            .flat_map(|s| &s.fonts)
            .filter(|f| f.media.iter().all(|m| media::matches(m, viewport)));
        self.rules = active.map(|f| Rule { face: f.clone(), needed: false }).collect();
        self.stale = true;
    }

    /// Finds the faces that match some text of the page by family, weight,
    /// style and characters. The others are never loaded.
    pub fn find_needed(&mut self, doc: &Document, styles: &StyleTree) {
        if self.rules.iter().all(|r| r.needed) {
            return;
        }
        let families: HashSet<Rc<str>> = self.rules.iter().map(|r| r.face.family.clone()).collect();
        let mut uses: HashSet<(Rc<str>, u16, bool)> = HashSet::new();
        let mut seen: HashSet<*const rustium_css::style::TextStyle> = HashSet::new();
        let mut chars: QuickMap<u32, ()> = (0x20..0x7f).map(|c| (c, ())).collect();
        let add = |chars: &mut QuickMap<u32, ()>, t: &str| {
            chars.extend(t.chars().map(|c| (c as u32, ())).filter(|c| !(0x20..0x7f).contains(&c.0)));
        };
        let visible = |n: NodeId| styles.get(n).is_some();
        for n in doc.flat_descendants(doc.page) {
            if let NodeData::Text(t) = &doc.node(n).data {
                if doc.flat_parent(n).is_some_and(visible) {
                    add(&mut chars, t);
                }
                continue;
            }
            let pseudo = |p| styles.pseudo(n, p);
            let all = [
                styles.get(n),
                pseudo(PseudoElement::Before),
                pseudo(PseudoElement::After),
                pseudo(PseudoElement::Marker),
                pseudo(PseudoElement::Placeholder),
            ];
            for s in all.into_iter().flatten() {
                for item in s.content.iter().flat_map(|c| c.iter()) {
                    if let rustium_css::style::ContentItem::Text(t) = item {
                        add(&mut chars, t);
                    }
                }
                if seen.insert(Rc::as_ptr(&s.text)) {
                    for f in s.text.font_family.iter() {
                        let f: Rc<str> = f.to_ascii_lowercase().into();
                        if families.contains(&f) {
                            uses.insert((f, s.text.font_weight, s.text.italic));
                        }
                    }
                }
            }
        }
        for (family, weight, italic) in uses {
            let score = |r: &Rule| face_distance((weight, italic), (r.face.weight, r.face.italic));
            let of_family = |r: &&mut Rule| r.face.family == family;
            let Some(best) = self.rules.iter().filter(|r| r.face.family == family).map(score).min() else { continue };
            for r in self.rules.iter_mut().filter(of_family).filter(|r| score(r) == best) {
                let ranges = &r.face.ranges;
                let covers = |c: &u32| ranges.iter().any(|&(a, b)| (a..=b).contains(c));
                if !r.needed && (ranges.is_empty() || chars.keys().any(covers)) {
                    r.needed = true;
                    self.stale = true;
                }
            }
        }
    }

    /// Files to request, after skipping sources that turned out unusable.
    pub fn missing(&mut self, installed: &FontContext) -> Vec<String> {
        if !self.stale {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        for r in self.rules.iter().filter(|r| r.needed) {
            if let Choice::Request(u) = self.choose(&r.face, installed) {
                if !out.iter().any(|o| o == u) {
                    out.push(u.to_string());
                }
            }
        }
        for u in &out {
            self.files.insert(u.clone(), State::Loading);
        }
        out
    }

    fn choose<'a>(&'a self, face: &'a FontFace, installed: &FontContext) -> Choice<'a> {
        for s in &face.sources {
            match s {
                FontSource::Local(name) if installed.has_local(name) => return Choice::Local(name),
                FontSource::Local(_) => {}
                FontSource::Url(u) => match self.files.get(&**u) {
                    None => return Choice::Request(u),
                    Some(State::Loading) => return Choice::Wait,
                    Some(State::Loaded(d)) => return Choice::File(u, d),
                    Some(State::Failed) => {}
                },
            }
        }
        Choice::Nothing
    }

    /// Records a finished download; `None` is a failure.
    pub fn receive(&mut self, url: &str, data: Option<Vec<u8>>) {
        let state = data.map_or(State::Failed, |d| State::Loaded(d.into()));
        self.files.insert(url.to_string(), state);
        self.stale = true;
    }

    /// Makes the loaded fonts available to layout.
    pub fn install(&mut self, fonts: &mut FontContext) {
        // Numbers are unique across pages, which share one font context.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if self.stale {
            self.stale = false;
            let mut active = Vec::new();
            for Rule { face, .. } in self.rules.iter().filter(|r| r.needed) {
                let source = match self.choose(face, fonts) {
                    Choice::Local(name) => WebFontSource::Local(name.clone()),
                    Choice::File(url, data) => WebFontSource::Data(url.clone(), data.clone()),
                    _ => continue,
                };
                active.push(Rc::new(WebFont {
                    family: face.family.clone(),
                    weight: face.weight,
                    italic: face.italic,
                    ranges: face.ranges.clone().into(),
                    source,
                }));
            }
            if !(active.is_empty() && self.active.is_empty()) {
                self.version = NEXT.fetch_add(1, Ordering::Relaxed);
            }
            self.active = active;
        }
        fonts.set_web_fonts(self.version, &self.active);
    }
}
