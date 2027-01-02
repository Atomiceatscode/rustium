//! Stylesheet parsing (CSS Syntax §5, CSS Nesting, Cascade Layers, Conditional Rules).

use crate::cascade::FrameAt;
use crate::media;
use crate::selector::{self, Selector};
use crate::tokenizer::{tokenize, Token};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    /// Lowercased, except for custom properties.
    pub name: Rc<str>,
    pub value: Rc<[Token]>,
    pub important: bool,
}

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: Rc<[Selector]>,
    pub declarations: Rc<[Declaration]>,
    /// Every media query list that must match, outermost first.
    pub media: Vec<Rc<[Token]>>,
    /// The container queries around it, of which all must match.
    pub containers: Vec<crate::container::Queries>,
    /// The `@scope` rules around it, outermost first.
    pub scopes: Vec<Rc<Scope>>,
    /// From `@starting-style`: what transitions of new boxes start with.
    pub starting: bool,
    /// Full dotted name of the cascade layer, if any.
    pub layer: Option<Rc<str>>,
}

/// What follows `@import`.
pub struct ImportParts<'a> {
    pub url: &'a Rc<str>,
    /// Empty for a layer without a name.
    pub layer: Option<Rc<str>>,
    pub supports: Option<&'a [Token]>,
    pub media: &'a [Token],
}

pub fn import_prelude(t: &[Token]) -> Option<ImportParts<'_>> {
    let (url, n) = match t {
        [Token::Url(u) | Token::String(u), ..] => (u, 1),
        [Token::Function(f), Token::String(u), Token::CloseParen, ..] if &**f == "url" => (u, 3),
        _ => return None,
    };
    let mut rest = trim(t.get(n..).unwrap_or(&[]));
    let (mut layer, mut supports) = (None, None);
    let after = |t: &'_ [Token], end: usize| (end + 1).min(t.len());
    match rest.first() {
        Some(t) if t.is_ident("layer") => {
            layer = Some("".into());
            rest = trim(&rest[1..]);
        }
        Some(Token::Function(f)) if &**f == "layer" => {
            let end = block_end(rest, 0);
            // Anything else in there makes it a media query that never holds.
            let mut names = trim(&rest[1..end]).to_vec();
            let fits = names.iter().enumerate().all(|(i, t)| if i % 2 == 0 { matches!(t, Token::Ident(_)) } else { *t == Token::Delim('.') });
            if fits && names.len() % 2 == 1 {
                layer = layer_names(&std::mem::take(&mut names)).into_iter().next().map(|n| n.as_str().into());
                rest = trim(&rest[after(rest, end)..]);
            }
        }
        _ => {}
    }
    if matches!(rest.first(), Some(Token::Function(f)) if &**f == "supports") {
        let end = block_end(rest, 0);
        supports = Some(&rest[1..end]);
        rest = trim(&rest[after(rest, end)..]);
    }
    Some(ImportParts { url, layer, supports, media: rest })
}

/// The part of the tree that an `@scope` rule is about.
#[derive(Debug, PartialEq)]
pub struct Scope {
    /// The elements that scopes start at; the root element without any.
    pub roots: Option<Rc<[Selector]>>,
    /// The elements that are outside again.
    pub limits: Rc<[Selector]>,
}

/// Parses what follows `@scope`.
pub fn scope(prelude: &[Token], around: selector::Around) -> Option<Scope> {
    let part = |t: &[Token]| {
        let end = block_end(t, 0);
        (t.first() == Some(&Token::OpenParen) && end < t.len()).then(|| (end, t[1..end].to_vec()))
    };
    let valid = |l: &[Selector]| l.iter().all(|s| s.pseudo.is_none() && !s.any(&|s| matches!(s, crate::selector::Simple::Slotted(_) | crate::selector::Simple::Part(_) | crate::selector::Simple::Cue(_))));
    let mut rest = trim(prelude);
    let mut roots = None;
    if let Some((end, t)) = part(rest) {
        roots = Some(selector::parse_related(&t, around).filter(|l| valid(l))?);
        rest = trim(&rest[end + 1..]);
    }
    let mut limits: Rc<[Selector]> = Rc::new([]);
    if rest.first().is_some_and(|t| t.is_ident("to")) {
        let (end, t) = part(trim(&rest[1..]))?;
        limits = selector::parse_in(&t, selector::Around { parent: Some(&selector::scope_itself()), ..around }).filter(|l| valid(l))?.into();
        rest = trim(&trim(&rest[1..])[end + 1..]);
    }
    rest.is_empty().then_some(Scope { roots, limits })
}

#[derive(Clone, Debug)]
pub struct Import {
    pub url: Rc<str>,
    pub media: Rc<[Token]>,
    /// The layer the imported rules go into; an empty name is anonymous.
    pub layer: Option<Rc<str>>,
    /// The layers that are declared before it.
    pub before: Vec<LayerName>,
}

pub use crate::fonts::{FontFace, FontSource};

/// A `@keyframes` rule: declarations by position from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframes {
    pub name: Rc<str>,
    pub frames: crate::cascade::KeyframeList,
    pub media: Vec<Rc<[Token]>>,
    pub layer: Option<Rc<str>>,
}

/// A layer that a sheet declares, if its media queries are true.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerName {
    pub name: Rc<str>,
    pub media: Vec<Rc<[Token]>>,
}

/// Names that no other layer has.
fn anonymous() -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("(anonymous {})", COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    pub imports: Vec<Import>,
    /// Layer names in order of first appearance.
    pub layers: Vec<LayerName>,
    pub fonts: Vec<FontFace>,
    pub palettes: Vec<crate::fonts::PaletteRule>,
    pub features: Vec<crate::fonts::FeatureRule>,
    pub keyframes: Vec<Keyframes>,
    pub properties: Vec<crate::register::PropertyRule>,
    pub counter_styles: Vec<crate::counter_style::CounterRule>,
    pub tries: Vec<crate::tries::TryRule>,
    pub crossings: Vec<crate::crossing::Crossing>,
    pub functions: Vec<Rc<crate::functions::FunctionRule>>,
    /// What `@scope` without a start is about, if not a whole tree.
    pub owner: Option<rustium_dom::NodeId>,
    pub namespaces: selector::Namespaces,
    /// Something came that no `@import` or `@namespace` may follow.
    pub late: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Context {
    pub(crate) media: Vec<Rc<[Token]>>,
    containers: Vec<crate::container::Queries>,
    pub(crate) layer: Option<Rc<str>>,
    parent: Option<Rc<[Selector]>>,
    scopes: Vec<Rc<Scope>>,
    starting: bool,
    /// Not at the top level of a sheet.
    inside: bool,
}

impl Stylesheet {
    /// Whether only the tree that it is for has to be styled again when it
    /// comes: it defines nothing that others could refer to.
    pub fn is_local(&self) -> bool {
        self.palettes.is_empty()
            && self.features.is_empty()
            && self.properties.is_empty()
            && self.counter_styles.is_empty()
            && self.tries.is_empty()
            && self.functions.is_empty()
    }

    pub fn parse(css: &str) -> Stylesheet {
        Self::parse_resolving(css, &|u| u.to_string())
    }

    /// Parses a style sheet, passing every `url()` through `resolve` so that
    /// relative URLs can be made absolute against the sheet's own address.
    pub fn parse_resolving(css: &str, resolve: &dyn Fn(&str) -> String) -> Stylesheet {
        Self::parse_with(css, resolve, Default::default())
    }

    /// Parses a part of a sheet whose namespaces have been named before.
    pub fn parse_with(css: &str, resolve: &dyn Fn(&str) -> String, namespaces: selector::Namespaces) -> Stylesheet {
        let mut tokens = tokenize(css);
        let mut in_url = false;
        let mut in_namespace = false;
        for t in &mut tokens {
            // Names of namespaces are no addresses.
            in_namespace = match t {
                Token::AtKeyword(k) if &**k == "namespace" => true,
                _ => in_namespace && *t != Token::Semicolon,
            };
            if in_namespace {
                continue;
            }
            match t {
                // A mere fragment always means the document of the element.
                Token::Url(u) if !u.starts_with('#') => *u = crate::tokenizer::with_address(u, |u| if u.is_empty() { String::new() } else { resolve(u) }).into(),
                Token::String(u) if in_url && !u.is_empty() && !u.starts_with('#') => *u = resolve(u).into(),
                Token::Whitespace => continue,
                _ => {}
            }
            in_url = matches!(t, Token::Function(f) if f.eq_ignore_ascii_case("url"));
        }
        let mut sheet = Stylesheet { namespaces, ..Default::default() };
        sheet.rule_list(&tokens, &Context::default());
        sheet
    }

    /// A copy whose rules also depend on `media` and sit inside `layer`, as
    /// for a sheet brought in by `@import` or `<link media>`.
    pub fn nested_in(&self, media: &Rc<[Token]>, layer: Option<&Rc<str>>) -> Stylesheet {
        let mut s = self.clone();
        if !media.is_empty() {
            s.rules.iter_mut().for_each(|r| r.media.insert(0, media.clone()));
            s.fonts.iter_mut().for_each(|f| f.media.insert(0, media.clone()));
            s.palettes.iter_mut().for_each(|p| p.media.insert(0, media.clone()));
            s.features.iter_mut().for_each(|f| f.media.insert(0, media.clone()));
            s.keyframes.iter_mut().for_each(|k| k.media.insert(0, media.clone()));
            s.properties.iter_mut().for_each(|p| p.media.insert(0, media.clone()));
            s.counter_styles.iter_mut().for_each(|c| c.media.insert(0, media.clone()));
            s.tries.iter_mut().for_each(|t| t.media.insert(0, media.clone()));
            s.crossings.iter_mut().for_each(|t| t.media.insert(0, media.clone()));
            s.functions.iter_mut().for_each(|f| Rc::make_mut(f).media.insert(0, media.clone()));
            s.layers.iter_mut().for_each(|l| l.media.insert(0, media.clone()));
        }
        if let Some(outer) = layer {
            let inside = |l: &Rc<str>| Rc::from(format!("{outer}.{l}"));
            s.rules.iter_mut().for_each(|r| r.layer = Some(r.layer.as_ref().map_or(outer.clone(), inside)));
            let put = |l: &mut Option<Rc<str>>| *l = Some(l.as_ref().map_or(outer.clone(), inside));
            s.fonts.iter_mut().for_each(|f| put(&mut f.layer));
            s.palettes.iter_mut().for_each(|p| put(&mut p.layer));
            s.features.iter_mut().for_each(|f| put(&mut f.layer));
            s.keyframes.iter_mut().for_each(|k| put(&mut k.layer));
            s.properties.iter_mut().for_each(|p| put(&mut p.layer));
            s.counter_styles.iter_mut().for_each(|c| put(&mut c.layer));
            s.tries.iter_mut().for_each(|t| put(&mut t.layer));
            s.crossings.iter_mut().for_each(|t| put(&mut t.layer));
            s.functions.iter_mut().for_each(|f| put(&mut Rc::make_mut(f).layer));
            s.layers.iter_mut().for_each(|l| l.name = inside(&l.name));
            let media = if media.is_empty() { Vec::new() } else { vec![media.clone()] };
            s.layers.insert(0, LayerName { name: outer.clone(), media });
        }
        s
    }

    fn rule_list(&mut self, t: &[Token], ctx: &Context) {
        let mut i = 0;
        while i < t.len() {
            match &t[i] {
                Token::Whitespace => i += 1,
                Token::Cdo | Token::Cdc if !ctx.inside => i += 1,
                Token::AtKeyword(name) => i = self.at_rule(name, t, i + 1, ctx),
                _ => {
                    let open = find_top_level(t, i, |t| *t == Token::OpenCurly);
                    let end = block_end(t, open);
                    if open < t.len() {
                        self.style_rule(&t[i..open], &t[open + 1..end], ctx);
                    }
                    i = end + 1;
                }
            }
        }
    }

    /// Handles the at-rule whose prelude starts at `i`; returns the index after it.
    fn at_rule(&mut self, name: &str, t: &[Token], i: usize, ctx: &Context) -> usize {
        let stop = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
        let prelude = trim(&t[i..stop]);
        let has_block = t.get(stop) == Some(&Token::OpenCurly);
        let end = if has_block { block_end(t, stop) } else { stop };
        let body = if has_block { &t[stop + 1..end] } else { &[][..] };
        let after = end + 1;
        // Only what holds style rules can stand inside of them.
        let nested = ctx.parent.as_ref().is_some_and(|p| !selector::is_scope_itself(p));
        if nested && !(has_block && matches!(name, "media" | "supports" | "layer" | "container" | "scope" | "starting-style")) {
            return after;
        }
        let early = !self.late && !ctx.inside;
        // What means nothing is as if it was not there.
        let known = has_block && !matches!(name, "import" | "namespace" | "charset");
        self.late |= !ctx.inside && known;
        let ctx = &Context { inside: true, ..ctx.clone() };
        match name {
            "media" if has_block => {
                let mut c = ctx.clone();
                c.media.push(prelude.into());
                self.nested_body(body, &c);
            }
            "supports" if has_block && media::supports(prelude) => self.nested_body(body, ctx),
            "layer" if has_block => {
                let mut c = ctx.clone();
                let name = match layer_names(prelude).into_iter().next() {
                    Some(n) => n,
                    None => anonymous(),
                };
                c.layer = Some(self.declare_layer(ctx, &name));
                self.nested_body(body, &c);
            }
            "layer" => {
                for n in layer_names(prelude) {
                    self.declare_layer(ctx, &n);
                }
            }
            "import" if !has_block && early && self.namespaces == Default::default() => {
                if let Some(i) = import_prelude(prelude) {
                    if let Some(t) = i.supports {
                        let bare = [&[Token::OpenParen], t, &[Token::CloseParen]].concat();
                        if !media::supports(t) && !media::supports(&bare) {
                            return end + 1;
                        }
                    }
                    let layer = i.layer.map(|l| if l.is_empty() { anonymous().into() } else { l });
                    self.imports.push(Import { url: i.url.clone(), media: i.media.into(), layer, before: self.layers.clone() });
                }
            }
            "namespace" if !has_block && early => {
                self.namespaces.add(prelude);
            }
            "font-face" if has_block => self.fonts.extend(crate::fonts::font_face(body, ctx)),
            "font-palette-values" if has_block => self.palettes.extend(crate::fonts::palette_rule(prelude, body, ctx)),
            "font-feature-values" if has_block => self.features.extend(crate::fonts::feature_rule(prelude, body, ctx)),
            "keyframes" | "-webkit-keyframes" if has_block => {
                if let Some(n) = match prelude { [Token::Ident(n) | Token::String(n)] => Some(n), _ => None }.filter(|n| !n.is_empty()) {
                    self.keyframes.push(Keyframes { name: n.clone(), frames: keyframes(body).into(), media: ctx.media.clone(), layer: ctx.layer.clone() });
                }
            }
            "counter-style" if has_block => {
                let list = declaration_list(body);
                self.counter_styles.extend(crate::counter_style::CounterRule::new(prelude, &list, &ctx.media, &ctx.layer));
            }
            "view-transition" if has_block && trim(prelude).is_empty() => {
                self.crossings.push(crate::crossing::Crossing::new(&declaration_list(body), &ctx.media, &ctx.layer));
            }
            "position-try" if has_block => {
                if let Some(name) = crate::tries::rule_name(prelude) {
                    let list = declaration_list(body).into_iter().filter(|d| !d.important && crate::tries::allows(&d.name));
                    self.tries.push(crate::tries::TryRule {
                        name,
                        declarations: list.flat_map(crate::raw::take_apart).collect(),
                        media: ctx.media.clone(),
                        layer: ctx.layer.clone(),
                    });
                }
            }
            "function" if has_block => self.functions.extend(crate::functions::FunctionRule::new(prelude, body, ctx).map(Rc::new)),
            "property" if has_block => {
                self.properties.extend(crate::register::PropertyRule::new(prelude, &declaration_list(body), &ctx.media, &ctx.layer));
            }
            "container" if has_block => {
                if let Some(q) = crate::container::parse(prelude) {
                    let mut c = ctx.clone();
                    c.containers.push(q);
                    self.nested_body(body, &c);
                }
            }
            "scope" if has_block => {
                let Some(scope) = scope(prelude, selector::Around { parent: ctx.parent.as_ref(), namespaces: &self.namespaces }) else { return after };
                let mut c = ctx.clone();
                c.scopes.push(Rc::new(scope));
                c.parent = Some(selector::scope_itself());
                self.nested_body(body, &c);
            }
            "starting-style" if has_block && trim(prelude).is_empty() => {
                let c = Context { starting: true, ..ctx.clone() };
                self.nested_body(body, &c);
            }
            _ => {}
        }
        end + 1
    }

    fn nested_body(&mut self, body: &[Token], ctx: &Context) {
        match &ctx.parent {
            Some(p) => self.style_block(body, p.clone(), ctx),
            None => self.rule_list(body, ctx),
        }
    }

    fn declare_layer(&mut self, ctx: &Context, name: &str) -> Rc<str> {
        let full: Rc<str> = match &ctx.layer {
            Some(p) => format!("{p}.{name}").into(),
            None => name.into(),
        };
        let l = LayerName { name: full.clone(), media: ctx.media.clone() };
        if !self.layers.contains(&l) {
            self.layers.push(l);
        }
        full
    }

    fn style_rule(&mut self, prelude: &[Token], body: &[Token], ctx: &Context) {
        // Elsewhere this would be a property.
        if let [Token::Ident(n), rest @ ..] = trim(prelude) {
            if n.starts_with("--") && trim(rest).first() == Some(&Token::Colon) {
                return;
            }
        }
        let Some(sel) = selector::parse_in(trim(prelude), selector::Around { parent: ctx.parent.as_ref(), namespaces: &self.namespaces }) else { return };
        self.late = true;
        self.style_block(body, sel.into(), ctx);
    }

    /// Parses a style block's contents: declarations mixed with nested rules.
    fn style_block(&mut self, t: &[Token], selectors: Rc<[Selector]>, ctx: &Context) {
        let mut inner = ctx.clone();
        inner.parent = Some(selectors.clone());
        let mut decls = Vec::new();
        let mut i = 0;
        while i < t.len() {
            if matches!(t[i], Token::Whitespace | Token::Semicolon) {
                i += 1;
                continue;
            }
            if let Token::AtKeyword(name) = &t[i] {
                self.flush(&mut decls, &selectors, ctx);
                i = self.at_rule(name, t, i + 1, &inner);
                continue;
            }
            let stop = find_top_level(t, i, |t| matches!(t, Token::OpenCurly | Token::Semicolon));
            let custom = matches!(&t[i], Token::Ident(n) if n.starts_with("--"))
                // One block can be a whole value if there is something to replace in it.
                || matches!((&t[i], trim(&t[i + 1..stop.max(i + 1)])), (Token::Ident(_), [Token::Colon]))
                    && t.get(stop) == Some(&Token::OpenCurly)
                    && crate::substitute::is_pending(&t[stop..block_end(t, stop)]);
            if t.get(stop) == Some(&Token::OpenCurly) && !custom {
                let end = block_end(t, stop);
                self.flush(&mut decls, &selectors, ctx);
                self.style_rule(&t[i..stop], &t[stop + 1..end], &inner);
                i = end + 1;
            } else {
                let stop = find_top_level(t, i, |t| *t == Token::Semicolon);
                decls.extend(declaration(&t[i..stop]).into_iter().flat_map(crate::raw::take_apart));
                i = stop + 1;
            }
        }
        self.flush(&mut decls, &selectors, ctx);
    }

    fn flush(&mut self, decls: &mut Vec<Declaration>, selectors: &Rc<[Selector]>, ctx: &Context) {
        if !decls.is_empty() {
            self.rules.push(StyleRule {
                selectors: selectors.clone(),
                declarations: std::mem::take(decls).into(),
                media: ctx.media.clone(),
                containers: ctx.containers.clone(),
                layer: ctx.layer.clone(),
                scopes: ctx.scopes.clone(),
                starting: ctx.starting,
            });
        }
    }
}

fn keyframes(body: &[Token]) -> Vec<(FrameAt, Rc<[Declaration]>)> {
    let mut frames = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let open = find_top_level(body, i, |t| *t == Token::OpenCurly);
        let end = block_end(body, open);
        if open >= body.len() {
            break;
        }
        let d: Rc<[Declaration]> = declaration_list(&body[open + 1..end]).into();
        for at in selector::split_commas(&body[i..open]) {
            let at = match trim(at) {
                [Token::Percentage(p)] if (0.0..=100.0).contains(p) => p / 100.0,
                [t] if t.is_ident("from") => 0.0,
                [t] if t.is_ident("to") => 1.0,
                // Without the element, a calculation is as good as can be.
                t if crate::math::gives(t, "%") => {
                    let at = crate::values::Cursor::new(t, Default::default()).lp().map_or(-1.0, |l| l.resolve(1.0));
                    if !(0.0..=1.0).contains(&at) {
                        continue;
                    }
                    at
                }
                t @ [Token::Ident(_), _, ..] => {
                    if let Some(Some(e)) = crate::timeline::Edge::parse(t) {
                        frames.push((FrameAt::Edge(e), d.clone()));
                    }
                    continue;
                }
                _ => continue,
            };
            frames.push((FrameAt::Part(at), d.clone()));
        }
        i = end + 1;
    }
    // Those on a timeline have no fixed place among the others.
    let part = |f: &(FrameAt, Rc<[Declaration]>)| if let FrameAt::Part(at) = f.0 { at } else { 2.0 };
    frames.sort_by(|a, b| part(a).total_cmp(&part(b)));
    frames
}

/// Parses the contents of a `style` attribute.
pub fn parse_declarations(css: &str) -> Vec<Declaration> {
    declaration_list(&tokenize(css))
}

pub fn declaration_list(t: &[Token]) -> Vec<Declaration> {
    declaration_ranges(t).into_iter().filter_map(|r| declaration(&t[r])).flat_map(crate::raw::take_apart).collect()
}
/// Where declarations could be in a block, without the rules between them.
pub(crate) fn declaration_ranges(t: &[Token]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if t[i] == Token::Whitespace {
            i += 1;
            continue;
        }
        if matches!(t[i], Token::AtKeyword(_)) {
            let stop = find_top_level(t, i, |t| matches!(t, Token::Semicolon | Token::OpenCurly));
            i = if t.get(stop) == Some(&Token::OpenCurly) { block_end(t, stop) + 1 } else { stop + 1 };
            continue;
        }
        let stop = find_top_level(t, i, |t| *t == Token::Semicolon);
        out.push(i..stop);
        i = stop + 1;
    }
    out
}

/// Declarations of descriptors, whose names can be those of properties with
/// other values.
pub(crate) fn descriptor_list(t: &[Token]) -> Vec<Declaration> {
    declaration_ranges(t).into_iter().filter_map(|r| any_declaration(&t[r])).collect()
}

pub(crate) fn declaration(t: &[Token]) -> Option<Declaration> {
    any_declaration(t).filter(|d| !d.value.iter().any(|t| matches!(t, Token::BadUrl)))
}

fn any_declaration(t: &[Token]) -> Option<Declaration> {
    let t = trim(t);
    let Token::Ident(name) = t.first()? else { return None };
    let rest = trim(&t[1..]);
    if rest.first() != Some(&Token::Colon) {
        return None;
    }
    let mut value = trim(&rest[1..]);
    let mut important = false;
    if let Some((last, before)) = value.split_last() {
        if last.is_ident("important") {
            let before = trim(before);
            if before.last() == Some(&Token::Delim('!')) {
                important = true;
                value = trim(&before[..before.len() - 1]);
            }
        }
    }
    let custom = name.starts_with("--");
    if crate::substitute::has_loose(value) {
        return None;
    }
    if (value.is_empty() && !custom) || value.contains(&Token::BadString) {
        return None;
    }
    if !crate::substitute::is_sound(value) || &**name == "--" {
        return None;
    }
    if custom && !is_balanced(value) {
        return None;
    }
    if !custom && !name.eq_ignore_ascii_case("result") && !crate::substitute::braces_fit(value) {
        return None;
    }
    let name = if custom { name.clone() } else { name.to_ascii_lowercase().into() };
    let mut open: Vec<Token> = Vec::new();
    for t in value {
        match t.closer() {
            Some(c) => open.push(c),
            None if open.last() == Some(t) => drop(open.pop()),
            None => {}
        }
    }
    // What the end of all text cut off is as good as closed.
    let value = if custom || open.is_empty() { value.into() } else { value.iter().cloned().chain(open.into_iter().rev()).collect() };
    Some(Declaration { name, value, important })
}

/// Whether every closing bracket has one that it closes.
fn is_balanced(t: &[Token]) -> bool {
    let mut open: Vec<Token> = Vec::new();
    t.iter().all(|t| {
        if let Some(c) = t.closer() {
            open.push(c);
        } else if open.last() == Some(t) {
            open.pop();
        } else {
            return !matches!(t, Token::CloseCurly | Token::CloseParen | Token::CloseSquare);
        }
        true
    })
}

fn layer_names(prelude: &[Token]) -> Vec<String> {
    selector::split_commas(prelude)
        .into_iter()
        .map(|p| {
            p.iter()
                .filter_map(|t| match t {
                    Token::Ident(i) => Some(i.to_string()),
                    Token::Delim('.') => Some(".".into()),
                    _ => None,
                })
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn trim(mut t: &[Token]) -> &[Token] {
    while let [Token::Whitespace, rest @ ..] = t {
        t = rest;
    }
    while let [rest @ .., Token::Whitespace] = t {
        t = rest;
    }
    t
}

/// First index at or after `i` where `pred` holds outside any nested block.
pub(crate) fn find_top_level(t: &[Token], i: usize, pred: impl Fn(&Token) -> bool) -> usize {
    let mut j = i;
    while j < t.len() {
        if pred(&t[j]) {
            return j;
        }
        j = if t[j].closer().is_some() { block_end(t, j) + 1 } else { j + 1 };
    }
    t.len()
}

/// Index of the token that closes the block opened at `open` (or the end).
pub fn block_end(t: &[Token], open: usize) -> usize {
    let mut stack = Vec::new();
    for (i, tok) in t.iter().enumerate().skip(open) {
        if let Some(c) = tok.closer() {
            stack.push(c);
        } else if stack.last() == Some(tok) {
            stack.pop();
            if stack.is_empty() {
                return i;
            }
        }
    }
    t.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_layers_and_media() {
        let s = Stylesheet::parse(
            "@layer base, theme; a{color:red; &:hover{color:blue} .b &{top:0} left:1px}
             @layer theme { @media (width > 1px) { p { top: 0 !important } } }
             @supports (display: flex) { q { a: b } } @supports (display: nonsense) { q { a: c } }",
        );
        assert_eq!(s.layers.iter().map(|l| &*l.name).collect::<Vec<_>>(), ["base", "theme"]);
        assert_eq!(s.rules.len(), 6);
        assert_eq!(s.rules[4].layer.as_deref(), Some("theme"));
        assert_eq!(s.rules[4].media.len(), 1);
        assert!(s.rules[4].declarations[0].important);
    }

    #[test]
    fn font_faces_and_keyframes() {
        let s = Stylesheet::parse(
            "@font-face{font-family:'My Font';src:url(a.eot);src:url(a.eot?#x) format('embedded-opentype'),
             url(a.woff2) format('woff2'),local(Arial);font-weight:100 900;unicode-range:U+0000-00FF, u+2E80-2EFF,U+4??;}
             @keyframes spin{from{top:0}50%,60%{top:1px}to{top:2px}} u+a{top:0}",
        );
        let f = &s.fonts[0];
        assert_eq!((&*f.family, f.weight), ("my font", Some((100.0, 900.0))));
        assert_eq!(f.sources, [FontSource::Url("a.woff2".into()), FontSource::Local("Arial".into())]);
        assert_eq!(f.ranges, [(0, 0xff), (0x2e80, 0x2eff), (0x400, 0x4ff)]);
        assert_eq!(s.keyframes[0].frames.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), [0.0, 0.5, 0.6, 1.0].map(FrameAt::Part));
        assert_eq!(s.rules.len(), 1);
    }

    #[test]
    fn recovers_from_errors() {
        let s = Stylesheet::parse("a { color red; width: 1px } b:bogus {x:y} } c { d: e }");
        assert_eq!(s.rules[0].declarations.len(), 1);
        assert_eq!(&*s.rules[0].declarations[0].name, "width");
        assert_eq!(parse_declarations("a:b; ;c:url(x;y);--E: {f}").len(), 3);
    }
}
