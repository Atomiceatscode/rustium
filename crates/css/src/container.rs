//! Container queries (CSS Conditional Rules 5 §4 and §5).

use crate::style::{Display, Skipping};
use crate::media;
use crate::parser::{block_end, trim};
use crate::cssom::token_text;
use crate::substitute::Substitution;
use crate::properties::{units_for, ApplyContext};
use crate::style::ComputedStyle;
use crate::tokenizer::Token;
use rustium_dom::{Document, NodeId};
use std::cell::{Cell, RefCell};
use rustium_dom::quick::HashMap;
use std::rc::Rc;

/// What an `@container` rule asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub name: Option<Rc<str>>,
    /// Empty if the container only has to exist.
    pub condition: Rc<[Token]>,
}

/// The queries of one rule, of which any may match.
pub type Queries = Rc<[Query]>;

const RESERVED: [&str; 5] = ["none", "and", "or", "not", "default"];

/// Whether an identifier can name a container.
pub(crate) fn is_name(s: &str) -> bool {
    let wide = ["initial", "inherit", "unset", "revert", "revert-layer", "revert-rule"];
    !RESERVED.iter().chain(&wide).any(|r| s.eq_ignore_ascii_case(r))
}

/// Parses what comes between `@container` and the block.
pub fn parse(t: &[Token]) -> Option<Queries> {
    let one = |t: &[Token]| {
        let t = trim(t);
        let (name, rest) = match t.first()? {
            Token::Ident(n) if is_name(n) => (Some(n.clone()), trim(&t[1..])),
            _ => (None, t),
        };
        // The form has to be right, whatever the features are.
        if !rest.is_empty() {
            check(rest, &|_, _| Some(None))?;
        }
        Some(Query { name, condition: rest.into() })
    };
    crate::selector::split_commas(t).into_iter().map(one).collect()
}

/// The axes that a container can be asked about.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Axes {
    pub width: bool,
    pub height: bool,
}
/// What a condition needs of a container.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Needs {
    axes: Axes,
    anchored: bool,
    scroll: bool,
}

/// How something scrolls or is scrolled: what `scroll-state()` asks about
/// (CSS Conditional 5 §4). Sides are top, right, bottom and left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollState {
    /// The edges that a sticky box is held at.
    pub stuck: [bool; 4],
    /// Whether something rests at it, across and down.
    pub snapped: [bool; 2],
    /// Where there is more to see.
    pub scrollable: [bool; 4],
    /// Where the last scrolling by some amount went.
    pub scrolled: [bool; 4],
}

/// What happens to a box that is laid out as if it had no contents, or that
/// keeps to itself in other ways (CSS Containment 2 §3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Containment {
    pub width: bool,
    pub height: bool,
    /// It has no baseline that others see.
    pub layout: bool,
    /// Its contents have their own formatting context.
    pub root: bool,
    /// Counters and quotes start anew inside.
    pub style: bool,
}

impl ComputedStyle {
    /// The axes along which this is a container for queries of sizes.
    pub fn container_axes(&self) -> Axes {
        let Some(v) = self.raw("container-type") else { return Axes::default() };
        if self.display.is_table() || self.display.is_table_part() || self.display.is_inline_box() {
            return Axes::default();
        }
        if v.iter().any(|t| t.is_ident("size")) {
            return Axes { width: true, height: true };
        }
        let inline = v.iter().any(|t| t.is_ident("inline-size"));
        let vertical = self.is_vertical();
        Axes { width: inline && !vertical, height: inline && vertical }
    }

    /// Whether queries can ask how it is placed.
    pub fn is_anchored_container(&self) -> bool {
        !self.raw.is_empty() && self.raw("container-type").is_some_and(|v| v.iter().any(|t| t.is_ident("anchored")))
    }

    /// Whether queries can ask how it is scrolled.
    pub fn is_scroll_state_container(&self) -> bool {
        !self.raw.is_empty() && self.raw("container-type").is_some_and(|v| v.iter().any(|t| t.is_ident("scroll-state")))
    }

    /// Whether it is a kind of box that containment works for.
    pub fn can_contain(&self) -> bool {
        !matches!(self.display, Display::None | Display::Contents | Display::Ruby | Display::RubyText)
            && (!self.display.is_table_part() || matches!(self.display, Display::TableCell | Display::TableCaption))
    }

    pub fn content_visibility(&self) -> Skipping {
        let Some(v) = self.raw("content-visibility").filter(|_| self.can_contain() && self.display != Display::TableCell && !self.display.is_table()) else { return Skipping::Never };
        match &v[..] {
            [t] if t.is_ident("hidden") => Skipping::Always,
            [t] if t.is_ident("auto") => Skipping::Auto,
            _ => Skipping::Never,
        }
    }

    /// Whether counters and quotes inside do not go on outside.
    pub fn contains_style(&self) -> bool {
        let keeps = |t: &Token| ["style", "strict", "content"].iter().any(|k| t.is_ident(k));
        !self.raw.is_empty() && self.display != Display::Contents && (self.raw("contain").is_some_and(|v| v.iter().any(keeps)) || self.content_visibility() != Skipping::Never)
    }

    /// Whether anything of it is kept from the rest of the page.
    pub fn is_contained(&self) -> bool {
        !self.raw.is_empty()
            && self.display != Display::Contents
            && (self.containment() != Containment::default() || self.raw("contain").is_some_and(|v| !v.iter().any(|t| t.is_ident("none"))))
    }

    pub fn containment(&self) -> Containment {
        if self.raw.is_empty() {
            return Containment::default();
        }
        let axes = self.container_axes();
        let sized = axes != Axes::default();
        let mut c = Containment { width: axes.width, height: axes.height, layout: false, root: sized, style: sized };
        for t in self.raw("contain").into_iter().flat_map(|v| v.iter()) {
            let Token::Ident(k) = t else { continue };
            match &*k.to_ascii_lowercase() {
                "size" => (c.width, c.height) = (true, true),
                "inline-size" if self.is_vertical() => c.height = true,
                "inline-size" => c.width = true,
                "strict" => c = Containment { width: true, height: true, layout: true, root: true, style: true },
                "content" => (c.layout, c.root, c.style) = (true, true, true),
                "layout" => (c.layout, c.root) = (true, true),
                "style" => c.style = true,
                "paint" => c.root = true,
                _ => {}
            }
        }
        if self.content_visibility() != Skipping::Never {
            (c.layout, c.root, c.style) = (true, true, true);
        }
        if self.skipped {
            (c.width, c.height) = (true, true);
        }
        if self.turn.swap {
            (c.width, c.height) = (c.height, c.width);
        }
        // Tables always have the size of their contents.
        if self.display.is_table() || self.display.is_table_part() {
            (c.width, c.height) = (false, false);
        }
        c
    }

    /// The size that stands in for that of the contents.
    pub fn contained_size(&self, width: bool) -> f32 {
        let v = self.raw(if width { "contain-intrinsic-width" } else { "contain-intrinsic-height" });
        let px = |t: &Token| if let Token::Dimension(v, _) = t { Some(*v) } else { None };
        let last = self.remembered[!width as usize].filter(|_| self.skipped && (self.content_visibility() == Skipping::Auto || v.is_some_and(|v| v.iter().any(|t| t.is_ident("auto")))));
        last.or_else(|| v.and_then(|v| v.iter().find_map(px))).unwrap_or(0.0)
    }

    /// Whether its content counts as one of a given size.
    pub fn has_contained_size(&self, width: bool) -> bool {
        let c = self.containment();
        let v = self.raw(if width { "contain-intrinsic-width" } else { "contain-intrinsic-height" });
        (if width { c.width } else { c.height }) && !(self.skipped && self.remembered[!width as usize].is_some()) && v.is_some_and(|v| v.iter().any(|t| matches!(t, Token::Dimension(..))))
    }

    fn is_named(&self, name: &str) -> bool {
        self.raw("container-name").is_some_and(|v| v.iter().any(|t| matches!(t, Token::Ident(n) if **n == *name)))
    }
}

/// What styles need to know about the elements around them.
#[derive(Default)]
pub struct Containers {
    /// The content boxes of the containers, from the last layout.
    pub sizes: HashMap<NodeId, (f32, f32)>,
    /// The `position-try-fallbacks` in use there.
    pub fallbacks: HashMap<NodeId, Rc<[Token]>>,
    /// How they were scrolled when that was last looked at.
    pub states: HashMap<NodeId, ScrollState>,
    /// Whether some style depends on that.
    pub(crate) scrolled: Cell<bool>,
    /// Styles of elements that queries can be about.
    pub(crate) styles: RefCell<HashMap<NodeId, Rc<ComputedStyle>>>,
    /// Whether some style depends on the size of a container.
    pub(crate) sized: Cell<bool>,
    /// Whether some rule asks for the style of a container.
    pub(crate) styled: bool,
}

/// What a query needs to be evaluated.
pub(crate) struct Around<'a> {
    pub doc: &'a Document,
    pub all: &'a Containers,
    pub cx: ApplyContext<'a>,
}

impl Containers {
    /// Whether styles have to follow the layout.
    pub fn follow_layout(&self) -> bool {
        self.sized.get() && self.styles.borrow().values().any(|s| s.container_axes() != Axes::default() || s.is_anchored_container())
    }
    pub fn asks_scrolling(&self) -> bool {
        self.scrolled.get()
    }
    /// The boxes that somebody wants to know the scrolling of.
    pub fn watched(&self) -> Vec<NodeId> {
        if !self.scrolled.get() {
            return Vec::new();
        }
        self.styles.borrow().iter().filter(|(_, s)| s.is_scroll_state_container()).map(|e| *e.0).collect()
    }
    pub fn is_container(&self, n: NodeId) -> bool {
        self.styles.borrow().get(&n).is_some_and(|s| s.container_axes() != Axes::default())
    }

    pub(crate) fn record(&self, n: NodeId, s: &Rc<ComputedStyle>) {
        if self.styled || !s.raw.is_empty() && (s.raw("container-type").is_some() || s.raw("container-name").is_some()) {
            self.styles.borrow_mut().insert(n, s.clone());
        } else if !self.styles.borrow().is_empty() {
            self.styles.borrow_mut().remove(&n);
        }
    }

    /// What `cqw` and `cqh` refer to for an element.
    pub(crate) fn unit_sizes(&self, doc: &Document, n: NodeId, own: bool) -> (Option<f32>, Option<f32>) {
        let mut out = (None, None);
        let styles = self.styles.borrow();
        if styles.is_empty() {
            return out;
        }
        let mut at = if own { Some(n) } else { doc.flat_parent(n) };
        while let Some(p) = at {
            if let (Some(s), Some(size)) = (styles.get(&p), self.sizes.get(&p)) {
                let axes = s.container_axes();
                if axes.width && out.0.is_none() {
                    out.0 = Some(size.0);
                }
                if axes.height && out.1.is_none() {
                    out.1 = Some(size.1);
                }
                if out.0.is_some() && out.1.is_some() {
                    break;
                }
            }
            at = doc.flat_parent(p);
        }
        out
    }
}

impl Around<'_> {
    /// Whether one of the queries matches for an element. `own` includes the
    /// element itself, for its pseudo-elements.
    /// `beside` says that the size of the element does not matter.
    pub fn matches(&self, queries: &Queries, n: NodeId, own: bool, beside: bool) -> bool {
        queries.iter().any(|q| self.query(q, n, own, beside) == Some(true))
    }

    fn query(&self, q: &Query, n: NodeId, own: bool, beside: bool) -> Option<bool> {
        let needed = needs(&q.condition)?;
        if needed.scroll {
            self.all.scrolled.set(true);
        }
        let styles = self.all.styles.borrow();
        let mut at = if own { Some(n) } else { self.doc.flat_parent(n) };
        while let Some(p) = at {
            if let Some(s) = styles.get(&p) {
                let axes = s.container_axes();
                let fits = (axes.width || !needed.axes.width) && (axes.height || !needed.axes.height) && (!needed.anchored || s.is_anchored_container()) && (!needed.scroll || s.is_scroll_state_container()) && !(beside && p == n && (needed.axes.width || needed.axes.height));
                if fits && q.name.as_ref().is_none_or(|name| s.is_named(name)) {
                    return self.condition(&q.condition, p, s);
                }
            }
            at = self.doc.flat_parent(p);
        }
        None
    }

    fn condition(&self, t: &[Token], p: NodeId, s: &ComputedStyle) -> Option<bool> {
        if t.is_empty() {
            return Some(true);
        }
        let size = self.all.sizes.get(&p).copied();
        // The siblings are those of the container.
        let sibling = if t.iter().any(crate::cascade::count) { crate::selector::place_among(self.doc, p) } else { (1, 1) };
        // Relative units are about what is around the container.
        let viewport = media::Viewport { container: self.all.unit_sizes(self.doc, p, false), ..self.cx.viewport };
        let this = Around { doc: self.doc, all: self.all, cx: ApplyContext { viewport, sibling, ..self.cx } };
        check(t, &|kind, t| {
            Some(match kind {
                Kind::Size => this.size(t, p, s, size),
                Kind::Style => this.style(t, p, s),
                Kind::Anchored => this.anchored(t, p, s),
                Kind::Scroll => this.scrolling(t, p, s),
                Kind::Other => None,
            })
        })?
    }

    fn with<T>(&self, n: NodeId, s: &ComputedStyle, f: impl FnOnce(&Substitution) -> T) -> T {
        let none = HashMap::default();
        let units = |t: &[Token]| units_for(s, "width", t, &self.cx);
        let styles = self.all.styles.borrow();
        let parent = self.doc.flat_parent(n).and_then(|p| styles.get(&p)).map_or(s, |p| p);
        let vars = (&*s.text.vars, &*parent.text.vars);
        f(&Substitution::new(&none, vars, &s.text.registry, &units, self.cx.viewport, Some((self.doc, n))))
    }

    fn length(&self, t: &[Token], n: NodeId, s: &ComputedStyle) -> Option<f32> {
        self.with(n, s, |c| c.typed(&c.value(t)?)).filter(|v| matches!(v.0, "" | "px")).map(|v| v.1)
    }

    fn size(&self, t: &[Token], n: NodeId, s: &ComputedStyle, size: Option<(f32, f32)>) -> Option<bool> {
        let (w, h) = size?;
        let vertical = s.is_vertical();
        let feature = |name: &str| {
            Some(match name {
                "width" => w,
                "height" => h,
                "inline-size" => if vertical { h } else { w },
                "block-size" => if vertical { w } else { h },
                "aspect-ratio" => w / h,
                _ => return None,
            })
        };
        if let Some(i) = t.iter().position(|t| *t == Token::Colon) {
            let [Token::Ident(name)] = trim(&t[..i]) else { return None };
            let name = name.to_ascii_lowercase();
            let value = trim(&t[i + 1..]);
            if name == "orientation" {
                let [Token::Ident(v)] = value else { return None };
                return match &*v.to_ascii_lowercase() {
                    "landscape" => Some(w > h),
                    "portrait" => Some(h >= w),
                    _ => None,
                };
            }
            if let Some(f) = name.strip_prefix("min-") {
                return Some(feature(f)? >= self.length(value, n, s)?);
            }
            if let Some(f) = name.strip_prefix("max-") {
                return Some(feature(f)? <= self.length(value, n, s)?);
            }
            return Some(feature(&name)? == self.length(value, n, s)?);
        }
        if let [Token::Ident(name)] = t {
            let name = name.to_ascii_lowercase();
            return if name == "orientation" { Some(true) } else { feature(&name).map(|v| v != 0.0) };
        }
        media::range(t, &|p| match p {
            [Token::Ident(k)] => feature(&k.to_ascii_lowercase()),
            p => self.length(p, n, s),
        })
    }

    fn anchored(&self, t: &[Token], n: NodeId, s: &ComputedStyle) -> Option<bool> {
        let query = fallback_query(t)?;
        let got = self.all.fallbacks.get(&n);
        if query.is_empty() {
            return Some(got.is_some());
        }
        let styles = self.all.styles.borrow();
        let around = std::iter::successors(self.doc.flat_parent(n), |&p| self.doc.flat_parent(p)).filter_map(|p| styles.get(&p)).find(|s| s.is_positioned() || s.holds_fixed());
        let cb = around.map_or(Default::default(), |s| s.text.course());
        Some(crate::tries::asks_for(query, got.map(|t| &**t), cb, s.text.course()))
    }

    fn scrolling(&self, t: &[Token], n: NodeId, s: &ComputedStyle) -> Option<bool> {
        let (feature, value) = scroll_query(t)?;
        let v = match value {
            Some(v) => match &self.with(n, s, |c| c.value(v))?[..] {
                [Token::Ident(v)] if is_scroll_value(feature, v) => v.to_ascii_lowercase(),
                _ => return None,
            },
            None => "any".into(),
        };
        let now = self.all.states.get(&n).copied().unwrap_or_default();
        let c = s.text.course();
        let (block, inline) = (c.block_sides(), c.inline_sides());
        if feature == "snapped" {
            let [x, y] = now.snapped;
            let (down, along) = if s.is_vertical() { (x, y) } else { (y, x) };
            return Some(match &*v {
                "none" => !x && !y,
                "any" => x || y,
                "x" => x,
                "y" => y,
                "block" => down,
                "inline" => along,
                _ => x && y,
            });
        }
        let on = match feature {
            "stuck" => now.stuck,
            "scrollable" => now.scrollable,
            _ => now.scrolled,
        };
        Some(match &*v {
            "none" => on == [false; 4],
            "any" => on != [false; 4],
            "top" => on[0],
            "right" => on[1],
            "bottom" => on[2],
            "left" => on[3],
            "y" => on[0] || on[2],
            "x" => on[1] || on[3],
            "block" => on[block[0]] || on[block[1]],
            "inline" => on[inline[0]] || on[inline[1]],
            "block-start" => on[block[0]],
            "block-end" => on[block[1]],
            "inline-start" => on[inline[0]],
            _ => on[inline[1]],
        })
    }

    fn style(&self, t: &[Token], n: NodeId, s: &ComputedStyle) -> Option<bool> {
        self.with(n, s, |c| c.style(t, &mut false))
    }
}

/// The value that `(fallback: …)` asks about, empty for any at all.
fn fallback_query(t: &[Token]) -> Option<&[Token]> {
    match t {
        [Token::Ident(k)] if k.eq_ignore_ascii_case("fallback") => Some(&[]),
        [Token::Ident(k), rest @ ..] if k.eq_ignore_ascii_case("fallback") => {
            let [Token::Colon, value @ ..] = trim(rest) else { return None };
            Some(trim(value)).filter(|v| crate::tries::is_query(v))
        }
        _ => None,
    }
}

fn is_scroll_value(feature: &str, v: &str) -> bool {
    let v = v.to_ascii_lowercase();
    match &*v {
        "none" => true,
        "x" | "y" | "block" | "inline" => feature != "stuck",
        "both" => feature == "snapped",
        "top" | "right" | "bottom" | "left" | "block-start" | "block-end" | "inline-start" | "inline-end" => feature != "snapped",
        _ => false,
    }
}
/// What `(stuck: top)` and the like ask about, and the value if there is one.
fn scroll_query(t: &[Token]) -> Option<(&'static str, Option<&[Token]>)> {
    let Token::Ident(k) = t.first()? else { return None };
    let feature = ["stuck", "snapped", "scrollable", "scrolled"].into_iter().find(|f| k.eq_ignore_ascii_case(f))?;
    match trim(&t[1..]) {
        [] => Some((feature, None)),
        [Token::Colon, v @ ..] => {
            let v = trim(v);
            let fits = matches!(v, [Token::Ident(v)] if is_scroll_value(feature, v)) || crate::substitute::is_pending(v);
            fits.then_some((feature, Some(v)))
        }
        _ => None,
    }
}

/// What the axes are that a condition needs, or nothing if it has parts that
/// are not known and so never holds.
fn needs(t: &[Token]) -> Option<Needs> {
    let axes = Cell::new(Axes::default());
    let known = Cell::new(true);
    let anchored = Cell::new(false);
    let scroll = Cell::new(false);
    if !t.is_empty() {
        check(t, &|kind, t| {
            match kind {
                Kind::Size => {
                    let mut found = false;
                    for t in t {
                        let Token::Ident(k) = t else { continue };
                        let k = k.to_ascii_lowercase();
                        let mut a = axes.get();
                        match k.trim_start_matches("min-").trim_start_matches("max-") {
                            // In vertical text these are the other way round.
                            "width" | "inline-size" => a.width = true,
                            "height" | "block-size" => a.height = true,
                            "aspect-ratio" | "orientation" => (a.width, a.height) = (true, true),
                            _ => continue,
                        }
                        found = true;
                        axes.set(a);
                    }
                    if !found {
                        known.set(false);
                    }
                }
                Kind::Style => {
                    let named = matches!(t.first(), Some(Token::Ident(k)) if k.starts_with("--"));
                    if !named && !t.iter().any(|t| matches!(t, Token::Delim('<' | '>' | '='))) {
                        known.set(false);
                    }
                }
                Kind::Anchored => {
                    anchored.set(true);
                    if fallback_query(t).is_none() {
                        known.set(false);
                    }
                }
                Kind::Scroll => {
                    scroll.set(true);
                    if scroll_query(t).is_none() {
                        known.set(false);
                    }
                }
                Kind::Other => known.set(false),
            }
            Some(None)
        })?;
    }
    // Conditions with unknown parts can still hold through the others, but
    // no container is right for them.
    known.get().then_some(Needs { axes: axes.get(), anchored: anchored.get(), scroll: scroll.get() })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Size,
    Style,
    Anchored,
    Scroll,
    Other,
}

/// Evaluates a condition where parts can be unknown. Returns nothing if the
/// form is wrong. `leaf` says the same about what is in parentheses.
fn check(t: &[Token], leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>) -> Option<Option<bool>> {
    group(t, Kind::Size, leaf)
}

fn group(t: &[Token], kind: Kind, leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>) -> Option<Option<bool>> {
    let mut t = trim(t);
    if t.first()?.is_ident("not") {
        let (v, rest) = part(trim(&t[1..]), kind, leaf)?;
        return rest.is_empty().then_some(v.map(|v| !v));
    }
    let (mut acc, mut rest) = part(t, kind, leaf)?;
    let mut op = "";
    loop {
        t = trim(rest);
        let Some(word) = t.first() else { return Some(acc) };
        let this = if word.is_ident("and") { "and" } else if word.is_ident("or") { "or" } else { return None };
        if !op.is_empty() && op != this || t.get(1) != Some(&Token::Whitespace) {
            return None;
        }
        op = this;
        let v;
        (v, rest) = part(trim(&t[1..]), kind, leaf)?;
        let stop = op == "or";
        acc = match (acc, v) {
            (Some(a), _) if a == stop => Some(stop),
            (_, Some(b)) if b == stop => Some(stop),
            (Some(_), Some(_)) => Some(!stop),
            _ => None,
        };
    }
}

/// One pair of parentheses, and what follows it.
fn part<'a>(
    t: &'a [Token],
    kind: Kind,
    leaf: &dyn Fn(Kind, &[Token]) -> Option<Option<bool>>,
) -> Option<(Option<bool>, &'a [Token])> {
    let kind = match t.first()? {
        Token::OpenParen => kind,
        Token::Function(f) if f.eq_ignore_ascii_case("style") && kind == Kind::Size => Kind::Style,
        Token::Function(f) if f.eq_ignore_ascii_case("anchored") && kind == Kind::Size => Kind::Anchored,
        Token::Function(f) if f.eq_ignore_ascii_case("scroll-state") && kind == Kind::Size => Kind::Scroll,
        Token::Function(_) => Kind::Other,
        _ => return None,
    };
    let end = block_end(t, 0);
    let inner = trim(t.get(1..end)?);
    let rest = t.get(end + 1..).unwrap_or(&[]);
    if inner.is_empty() {
        return None;
    }
    let nested = kind != Kind::Other
        && match inner.first() {
            Some(Token::OpenParen) => true,
            Some(Token::Function(f)) => kind == Kind::Size && (f.eq_ignore_ascii_case("style") || f.eq_ignore_ascii_case("anchored") || f.eq_ignore_ascii_case("scroll-state")),
            Some(t) => t.is_ident("not"),
            None => false,
        };
    // What cannot be read stands for something newer.
    let v = if nested { group(inner, kind, leaf).unwrap_or(None) } else { leaf(kind, inner)? };
    Some((v, rest))
}


/// The names and conditions of an `@container` rule as text.
pub fn describe(prelude: &str) -> Option<Vec<(String, String)>> {
    let q = parse(&crate::tokenizer::tokenize(prelude))?;
    Some(q.iter().map(|q| (q.name.as_deref().map_or(String::new(), crate::cssom::escape), text(&q.condition))).collect())
}

fn text(t: &[Token]) -> String {
    let mut out = String::new();
    // Names keep their case where authors choose them.
    let mut value = None;
    let mut depth = 0;
    // Inside `scroll-state()` everything is a word of the language.
    let mut scroll = None;
    let mut i = 0;
    while i < t.len() {
        let gap = |out: &mut String| {
            if !out.ends_with([' ', '(']) {
                out.push(' ');
            }
        };
        match &t[i] {
            Token::Whitespace => gap(&mut out),
            Token::OpenParen | Token::Function(_) => {
                if let Token::Function(f) = &t[i] {
                    out += &f.to_ascii_lowercase();
                }
                out.push('(');
                if matches!(&t[i], Token::Function(f) if f.eq_ignore_ascii_case("scroll-state")) {
                    scroll = Some(depth);
                }
                depth += 1;
            }
            Token::CloseParen => {
                out.truncate(out.trim_end().len());
                out.push(')');
                depth -= 1;
                if scroll == Some(depth) {
                    scroll = None;
                }
                if value.is_some_and(|d| depth < d) {
                    value = None;
                }
            }
            Token::Colon => {
                out.truncate(out.trim_end().len());
                out += ": ";
                value = value.or(Some(depth));
            }
            Token::Delim(c @ ('<' | '>' | '=')) => {
                gap(&mut out);
                out.push(*c);
                if *c != '=' && t.get(i + 1) == Some(&Token::Delim('=')) {
                    out.push('=');
                    i += 1;
                }
                out.push(' ');
            }
            Token::Ident(k) if (value.is_none() || scroll.is_some()) && !k.starts_with("--") => out += &k.to_ascii_lowercase(),
            other => out += &token_text(std::slice::from_ref(other)),
        }
        i += 1;
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn known(s: &str, size: bool) -> Option<Option<bool>> {
        check(&tokenize(s), &|k, t| Some(if k == Kind::Size { Some(t.first() == Some(&Token::Ident("yes".into())) && size) } else { None }))
    }

    #[test]
    fn conditions() {
        assert_eq!(known("(yes)", true), Some(Some(true)));
        assert_eq!(known("not (yes)", true), Some(Some(false)));
        assert_eq!(known("(yes) and (no)", true), Some(Some(false)));
        assert_eq!(known("(no) or ((yes) and (not (no)))", true), Some(Some(true)));
        assert_eq!(known("(yes) or foo(x)", true), Some(Some(true)));
        assert_eq!(known("(yes) and foo(x)", true), Some(None));
        for bad in ["yes", "(yes) and (no) or (yes)", "not", "(yes) (no)", "()"] {
            assert_eq!(known(bad, true), None, "{bad}");
        }
    }

    #[test]
    fn preludes() {
        let q = parse(&tokenize("card (width > 40em)")).unwrap();
        assert_eq!(q[0].name.as_deref(), Some("card"));
        assert_eq!(needs(&q[0].condition), Some(Needs { axes: Axes { width: true, height: false }, anchored: false, scroll: false }));
        assert_eq!(parse(&tokenize("card")).unwrap()[0].condition.len(), 0);
        assert_eq!(parse(&tokenize("a, (height)")).unwrap().len(), 2);
        assert!(parse(&tokenize("none (width)")).is_none());
        assert!(parse(&tokenize("")).is_none());
        let text = |s| describe(s).unwrap().remove(0);
        assert_eq!(text("A  NOT (Width>=10px )"), ("A".into(), "not (width >= 10px)".into()));
        assert_eq!(text("STYLE(--Foo:Bar)"), ("".into(), "style(--Foo: Bar)".into()));
    }
}
