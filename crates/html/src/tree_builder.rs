//! HTML tree construction (HTML Standard §13.2.6).
//!
//! Method and comment names follow the insertion modes and algorithms in the
//! specification. Not implemented: `template for` content patching.

use crate::quirks;
use crate::sieve::{Action, Sieve};
use crate::tokenizer::{State, Tag, Token, Tokenizer};
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;
use rustium_dom::{can_host_shadow, Attribute, Document, Namespace, NodeData, NodeId, QuirksMode, Shadow};
use Namespace::{Html, MathMl, Svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

enum Formatting {
    Marker,
    Element(NodeId, Tag),
}

/// What to do with a token after a rule has run.
enum Next {
    Done,
    Reprocess(Token),
}
use Next::{Done, Reprocess};

type Place = (NodeId, Option<NodeId>);

/// A `<template for>` that is open. Its content goes where a processing
/// instruction elsewhere marks a place.
struct Patch {
    template: NodeId,
    /// The marks, which are gone afterwards.
    marks: (NodeId, Option<NodeId>),
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The "scripting flag": when set, `noscript` content is treated as raw text.
    pub scripting: bool,
    /// Whether `<template shadowrootmode>` makes shadow roots.
    pub shadow_roots: bool,
}

pub struct TreeBuilder {
    doc: Document,
    tok: Tokenizer,
    mode: Mode,
    original_mode: Mode,
    stack: Vec<NodeId>,
    active: Vec<Formatting>,
    template_modes: Vec<Mode>,
    head: Option<NodeId>,
    form: Option<NodeId>,
    context: Option<NodeId>,
    frameset_ok: bool,
    foster: bool,
    table_text: String,
    skip_newline: bool,
    scripting: bool,
    shadow_roots: bool,
    done: bool,
    /// A script whose end tag was just seen.
    script: Option<NodeId>,
    /// The names of custom elements that scripts have defined.
    pub custom: Rc<HashSet<String>>,
    /// Elements with such a name that have just been made.
    made: Vec<NodeId>,
    /// What markup has to pass, if it is sanitized.
    pub sieve: Option<Rc<Sieve>>,
    /// Where the children of some elements go instead: those of the root of
    /// a fragment that is parsed right into a tree, and those of elements that
    /// are not kept.
    moved: HashMap<NodeId, Place>,
    patches: Vec<Patch>,
    /// Nodes to take out of the tree before parsing goes on.
    pub gone: Vec<NodeId>,
    /// There has been a `<template for>` with a place.
    pub patched: bool,
    /// The node that things are inserted before is no longer where it was.
    pub lost: bool,
    /// Whether the input ended within a script.
    pub unclosed: Option<NodeId>,
    /// The fragment is parsed right into a tree.
    pub streams: bool,
    /// A missing DOCTYPE does not make it an old page.
    pub modern: bool,
    /// Whether the fragment goes into a form.
    pub in_form: bool,
    /// The context is in a document in quirks mode.
    pub quirks: QuirksMode,
}

/// Why the parser stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// A script is complete and has to run before parsing goes on.
    Script(NodeId),
    /// The nodes in `gone` have to leave the tree.
    Remove,
    /// A custom element whose constructor has to run.
    Custom(NodeId),
    /// The rest of the input has to wait.
    Paused,
    Done,
}

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const IMPLIED: &[&str] = &["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"];
const IMPLIED_THOROUGH: &[&str] = &["caption", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"];
const TABLE_SECTIONS: &[&str] = &["tbody", "tfoot", "thead"];

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn is_special(ns: Namespace, name: &str) -> bool {
    match ns {
        Html => matches!(
            name,
            "address" | "applet" | "area" | "article" | "aside" | "base" | "basefont" | "bgsound" | "blockquote"
                | "body" | "br" | "button" | "caption" | "center" | "col" | "colgroup" | "dd" | "details" | "dir"
                | "div" | "dl" | "dt" | "embed" | "fieldset" | "figcaption" | "figure" | "footer" | "form"
                | "frame" | "frameset" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "header" | "hgroup"
                | "hr" | "html" | "iframe" | "img" | "input" | "keygen" | "li" | "link" | "listing" | "main"
                | "marquee" | "menu" | "meta" | "nav" | "noembed" | "noframes" | "noscript" | "object" | "ol"
                | "p" | "param" | "plaintext" | "pre" | "script" | "search" | "section" | "select" | "source"
                | "style" | "summary" | "table" | "tbody" | "td" | "template" | "textarea" | "tfoot" | "th"
                | "thead" | "title" | "tr" | "track" | "ul" | "wbr" | "xmp"
        ),
        MathMl => matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
        Svg => matches!(name, "foreignObject" | "desc" | "title"),
        _ => false,
    }
}

impl TreeBuilder {
    pub fn new(input: &str, opts: &Options) -> Self {
        Self {
            doc: Document::new(),
            tok: Tokenizer::new(input),
            mode: Mode::Initial,
            original_mode: Mode::Initial,
            stack: Vec::new(),
            active: Vec::new(),
            template_modes: Vec::new(),
            head: None,
            form: None,
            context: None,
            frameset_ok: true,
            foster: false,
            table_text: String::new(),
            skip_newline: false,
            scripting: opts.scripting,
            shadow_roots: opts.shadow_roots,
            done: false,
            script: None,
            custom: Rc::default(),
            made: Vec::new(),
            sieve: None,
            moved: HashMap::default(),
            patches: Vec::new(),
            gone: Vec::new(),
            patched: false,
            lost: false,
            unclosed: None,
            in_form: false,
            streams: false,
            modern: false,
            quirks: QuirksMode::NoQuirks,
        }
    }

    /// Prepares for parsing a fragment right into a tree, with `resume`. The
    /// context has to be an element of that document.
    pub fn stream(&mut self, doc: &mut Document, context: NodeId, place: (NodeId, Option<NodeId>)) {
        std::mem::swap(&mut self.doc, doc);
        let e = self.doc.element(context).expect("the context is an element");
        let (ns, name, attrs) = (e.ns, e.name.clone(), e.attrs.clone());
        let form = std::iter::successors(Some(context), |&n| self.doc.parent(n)).find(|&n| self.is(n, "form"));
        self.in_form = form.is_some();
        let root = self.begin_fragment(ns, &name, attrs, None);
        self.moved.insert(root, place);
        self.streams = true;
        std::mem::swap(&mut self.doc, doc);
    }

    /// Parses into `doc` until a script has to run. The document must be the
    /// same each time, but it can change in between.
    pub fn resume(&mut self, doc: &mut Document) -> Step {
        std::mem::swap(&mut self.doc, doc);
        let step = self.advance();
        if step == Step::Done && !self.scripting {
            crate::select::update_selectedcontent(&mut self.doc);
        }
        std::mem::swap(&mut self.doc, doc);
        step
    }
    pub fn open_elements(&self) -> &[NodeId] {
        &self.stack
    }
    /// Whether the node that a stream goes before is no longer there.
    pub fn is_displaced(&self, doc: &Document) -> bool {
        self.stack.first().and_then(|r| self.moved.get(r)).is_some_and(|&(p, b)| b.is_some_and(|b| doc.parent(b) != Some(p)))
    }
    /// Whether more may still come into an element.
    pub fn is_open(&self, n: NodeId) -> bool {
        self.stack.contains(&n)
    }
    /// Goes on with another element in the place of an open one.
    pub fn replace(&mut self, old: NodeId, new: NodeId) {
        for n in self.stack.iter_mut().filter(|n| **n == old) {
            *n = new;
        }
    }
    /// Input, with the insertion point of `document.write`.
    pub fn input(&mut self) -> &mut Tokenizer {
        &mut self.tok
    }

    pub fn parse_document(mut self) -> Document {
        self.run();
        crate::select::update_selectedcontent(&mut self.doc);
        self.doc
    }

    /// HTML fragment parsing algorithm. The parsed nodes become the children
    /// of the returned node.
    pub fn parse_fragment(mut self, ns: Namespace, name: &str, attrs: Vec<Attribute>) -> (Document, NodeId) {
        let page = self.doc.page;
        self.doc.quirks = self.quirks;
        let root = self.begin_fragment(ns, name, attrs, Some(page));
        self.run();
        crate::select::update_selectedcontent(&mut self.doc);
        self.doc.unclosed = self.unclosed;
        (self.doc, root)
    }
    fn begin_fragment(&mut self, ns: Namespace, name: &str, attrs: Vec<Attribute>, page: Option<NodeId>) -> NodeId {
        let ctx = self.doc.create_element(ns, name, attrs);
        self.context = Some(ctx);
        if ns == Html {
            self.tok.state = match name {
                "title" | "textarea" => State::Rcdata,
                "style" | "xmp" | "iframe" | "noembed" | "noframes" => State::Rawtext,
                "script" => State::ScriptData,
                "noscript" if self.scripting => State::Rawtext,
                "plaintext" => State::Plaintext,
                _ => State::Data,
            };
            if name == "template" {
                self.template_modes.push(Mode::InTemplate);
            }
        }
        if self.in_form || ns == Html && name == "form" {
            self.form = Some(ctx);
        }
        let root = self.doc.create_element(Html, "html", vec![]);
        if let Some(p) = page {
            self.doc.append(p, root);
        }
        self.stack.push(root);
        self.reset_insertion_mode();
        root
    }

    fn run(&mut self) {
        loop {
            match self.advance() {
                Step::Done => break,
                Step::Remove => std::mem::take(&mut self.gone).into_iter().for_each(|n| self.doc.detach(n)),
                _ => {}
            }
        }
    }

    fn advance(&mut self) -> Step {
        loop {
            if self.done {
                while let Some(p) = self.patches.pop() {
                    self.end_patch(p);
                }
            }
            if !self.gone.is_empty() {
                return Step::Remove;
            }
            if self.done {
                return Step::Done;
            }
            if !self.made.is_empty() {
                return Step::Custom(self.made.remove(0));
            }
            if let Some(s) = self.script.take() {
                return Step::Script(s);
            }
            self.tok.allow_cdata =
                self.adjusted_current().and_then(|n| self.doc.element(n)).is_some_and(|e| e.ns != Html);
            let Some(token) = self.tok.poll_token() else { return Step::Paused };
            if std::mem::take(&mut self.skip_newline) && token == Token::Char('\n') {
                continue;
            }
            let mut next = self.dispatch(token);
            while let Reprocess(t) = next {
                next = self.dispatch(t);
            }
        }
    }

    // ---- content for other places -------------------------------------

    fn is_patch(&self, n: NodeId) -> bool {
        self.patches.iter().any(|p| p.template == n)
    }
    /// Starts a `<template for>` if there is a place for its content.
    fn start_patch(&mut self, tag: &Tag) -> bool {
        if tag.attr("for").is_none_or(str::is_empty) || self.shadow_roots && self.shadow_host(tag).is_some() {
            return false;
        }
        let template = self.make(Html, tag);
        let Some(name) = self.doc.attr(template, "for").map(str::to_string).filter(|_| self.action(template) == Action::Keep) else { return false };
        let place = self.appropriate_place(None);
        let Some((mut scope, _)) = self.land(place) else { return false };
        // From the body of a page its head can be reached.
        if self.context.is_none() && self.is(scope, "body") {
            scope = self.doc.parent(scope).filter(|&p| Some(p) == self.doc.document_element()).unwrap_or(scope);
        }
        let used = |n: NodeId| self.patches.iter().any(|p| p.marks.0 == n);
        let Some(mark) = self.doc.find_mark(scope, &name, &used) else { return false };
        let Some(parent) = self.doc.parent(mark) else { return false };
        let target = |n: NodeId| match &self.doc.node(n).data {
            NodeData::ProcessingInstruction { target, .. } => target,
            _ => "",
        };
        let mut end = None;
        if target(mark) == "start" {
            // The end that belongs to it, or that of the parent.
            let mut depth = 0;
            let mut old = Vec::new();
            for &n in &self.doc.children(parent)[self.doc.index(mark) + 1..] {
                match target(n) {
                    "start" => depth += 1,
                    "end" if depth == 0 => {
                        end = Some(n);
                        break;
                    }
                    "end" => depth -= 1,
                    _ => {}
                }
                old.push(n);
            }
            self.gone.extend(old);
            self.moved.insert(template, (parent, end));
        } else {
            self.moved.insert(template, (parent, Some(mark)));
        }
        if let Some(e) = self.doc.element_mut(template) {
            e.template = None;
        }
        self.patches.push(Patch { template, marks: (mark, end) });
        self.patched = true;
        self.stack.push(template);
        true
    }
    fn end_patch(&mut self, p: Patch) {
        self.moved.remove(&p.template);
        let marks = [Some(p.marks.0), p.marks.1];
        self.gone.extend(marks.into_iter().flatten().filter(|&n| self.doc.parent(n).is_some()));
    }

    // ---- node queries -------------------------------------------------

    fn current(&self) -> NodeId {
        *self.stack.last().expect("stack of open elements is empty")
    }
    fn adjusted_current(&self) -> Option<NodeId> {
        match self.context {
            Some(c) if self.stack.len() == 1 => Some(c),
            _ => {
                let n = self.stack.last().copied()?;
                // Content for another place is read as if it were written there.
                let there = self.moved.get(&n).filter(|_| self.is_patch(n)).map(|p| p.0);
                Some(there.filter(|&p| self.doc.element(p).is_some()).unwrap_or(n))
            }
        }
    }
    fn is(&self, id: NodeId, name: &str) -> bool {
        self.doc.is_html(id, name)
    }
    fn is_any(&self, id: NodeId, names: &[&str]) -> bool {
        self.doc.element(id).is_some_and(|e| e.ns == Html && names.contains(&e.name.as_str()))
    }
    fn current_is(&self, name: &str) -> bool {
        self.is(self.current(), name)
    }
    fn on_stack(&self, name: &str) -> bool {
        self.stack.iter().any(|&n| self.is(n, name))
    }
    /// Whether the parser "is parsing template contents".
    fn in_template_contents(&self) -> bool {
        self.on_stack("template") || self.context.is_some_and(|c| self.is(c, "template"))
    }
    fn node_is_special(&self, id: NodeId) -> bool {
        self.doc.element(id).is_some_and(|e| is_special(e.ns, &e.name))
    }

    fn is_scope_boundary(&self, id: NodeId, scope: Scope) -> bool {
        let e = self.doc.element(id).unwrap();
        let name = e.name.as_str();
        if scope == Scope::Table {
            return e.ns == Html && matches!(name, "html" | "table" | "template");
        }
        match e.ns {
            Html => {
                matches!(
                    name,
                    "applet" | "caption" | "html" | "table" | "td" | "th" | "marquee" | "object" | "select" | "template"
                ) || (scope == Scope::ListItem && matches!(name, "ol" | "ul"))
                    || (scope == Scope::Button && name == "button")
            }
            _ => is_special(e.ns, name),
        }
    }

    fn scan_scope(&self, scope: Scope, target: impl Fn(NodeId) -> bool) -> bool {
        for &n in self.stack.iter().rev() {
            if target(n) {
                return true;
            }
            if self.is_scope_boundary(n, scope) {
                return false;
            }
        }
        false
    }
    fn in_scope(&self, name: &str, scope: Scope) -> bool {
        self.scan_scope(scope, |n| self.is(n, name))
    }
    fn any_in_scope(&self, names: &[&str], scope: Scope) -> bool {
        self.scan_scope(scope, |n| self.is_any(n, names))
    }

    // ---- stack manipulation -------------------------------------------

    fn pop_until(&mut self, names: &[&str]) {
        while let Some(n) = self.stack.pop() {
            if self.is_any(n, names) {
                break;
            }
        }
    }
    fn clear_back_to(&mut self, names: &[&str]) {
        while !self.is_any(self.current(), names) && !self.is_any(self.current(), &["template", "html"]) {
            self.stack.pop();
        }
    }
    fn generate_implied_end_tags(&mut self, except: &str) {
        while let Some(e) = self.stack.last().and_then(|&n| self.doc.element(n)) {
            if e.ns != Html || e.name == except || !IMPLIED.contains(&e.name.as_str()) {
                break;
            }
            self.stack.pop();
        }
    }
    fn generate_all_implied_end_tags_thoroughly(&mut self) {
        while self.is_any(self.current(), IMPLIED) || self.is_any(self.current(), IMPLIED_THOROUGH) {
            self.stack.pop();
        }
    }
    fn close_p(&mut self) {
        self.generate_implied_end_tags("p");
        self.pop_until(&["p"]);
    }
    fn close_p_in_button_scope(&mut self) {
        if self.in_scope("p", Scope::Button) {
            self.close_p();
        }
    }

    // ---- active formatting elements -----------------------------------

    fn active_index(&self, id: NodeId) -> Option<usize> {
        self.active.iter().rposition(|f| matches!(f, Formatting::Element(e, _) if *e == id))
    }

    /// The last entry named `name` after the last marker.
    fn active_since_marker(&self, name: &str) -> Option<(usize, NodeId)> {
        for (i, f) in self.active.iter().enumerate().rev() {
            match f {
                Formatting::Marker => return None,
                Formatting::Element(id, t) if t.name == name => return Some((i, *id)),
                _ => {}
            }
        }
        None
    }

    fn push_active(&mut self, id: NodeId, tag: Tag) {
        // "Noah's Ark clause": at most three identical entries per marker span.
        let same = |t: &Tag| {
            t.name == tag.name && t.attrs.len() == tag.attrs.len() && t.attrs.iter().all(|a| tag.attrs.contains(a))
        };
        let mut count = 0;
        let mut earliest = None;
        for (i, f) in self.active.iter().enumerate().rev() {
            match f {
                Formatting::Marker => break,
                Formatting::Element(_, t) if same(t) => {
                    count += 1;
                    earliest = Some(i);
                }
                _ => {}
            }
        }
        if count >= 3 {
            self.active.remove(earliest.unwrap());
        }
        self.active.push(Formatting::Element(id, tag));
    }

    fn clear_active_to_marker(&mut self) {
        while let Some(f) = self.active.pop() {
            if matches!(f, Formatting::Marker) {
                break;
            }
        }
    }

    fn reconstruct_formatting(&mut self) {
        let open = |s: &Self, i: usize| match &s.active[i] {
            Formatting::Marker => true,
            Formatting::Element(id, _) => s.stack.contains(id),
        };
        let mut i = self.active.len();
        while i > 0 && !open(self, i - 1) {
            i -= 1;
        }
        for i in i..self.active.len() {
            let Formatting::Element(_, tag) = &self.active[i] else { unreachable!() };
            let tag = tag.clone();
            let id = self.insert_html(&tag);
            self.active[i] = Formatting::Element(id, tag);
        }
    }

    // ---- insertion ----------------------------------------------------

    fn appropriate_place(&self, override_target: Option<NodeId>) -> Place {
        let target = override_target.unwrap_or_else(|| self.current());
        let mut place = (target, None);
        if self.foster && self.is_any(target, &["table", "tbody", "tfoot", "thead", "tr"]) {
            let last = self.stack.iter().rposition(|&n| self.is_any(n, &["template", "table"]));
            place = match last {
                None => return (self.stack[0], None),
                Some(i) if self.is(self.stack[i], "template") => (self.stack[i], None),
                Some(i) => match self.doc.parent(self.stack[i]) {
                    Some(p) => (p, Some(self.stack[i])),
                    None => (self.stack[i - 1], None),
                },
            };
        }
        match self.doc.element(place.0).and_then(|e| e.template) {
            Some(contents) => (contents, None),
            None => place,
        }
    }

    /// Moves a node, or only takes it out if it cannot be there. Scripts can
    /// have changed the tree in ways that the parser never does.
    fn move_to(&mut self, n: NodeId, parent: NodeId, before: Option<NodeId>) {
        self.doc.detach(n);
        let mut around = Some(parent);
        while let Some(a) = around {
            if a == n {
                return;
            }
            around = self.doc.parent(a).or_else(|| self.doc.shadow(a).map(|s| s.host));
        }
        if matches!(self.doc.node(parent).data, NodeData::Document) && self.doc.children(parent).iter().any(|&c| self.doc.element(c).is_some()) {
            return;
        }
        let before = before.filter(|&b| self.doc.parent(b) == Some(parent));
        self.doc.insert(parent, n, before);
    }

    /// Where a node really goes. There may be no such place any more.
    fn land(&mut self, place: Place) -> Option<Place> {
        let Some(&(parent, before)) = self.moved.get(&place.0) else { return Some(place) };
        if before.is_some_and(|b| self.doc.parent(b) != Some(parent)) {
            if self.is_patch(place.0) {
                return Some((parent, None));
            }
            // Only the root is where the caller wants everything.
            self.lost |= self.moved.get(&self.stack[0]) == Some(&(parent, before));
            return None;
        }
        Some((parent, before))
    }
    fn action(&self, n: NodeId) -> Action {
        match (&self.sieve, self.doc.element(n)) {
            (Some(s), Some(e)) => s.action(e.ns, &e.name),
            _ => Action::Keep,
        }
    }
    /// Makes an element with the attributes that it may have.
    fn make(&mut self, ns: Namespace, tag: &Tag) -> NodeId {
        let mut attrs = tag.attrs.clone();
        if let Some(s) = &self.sieve {
            attrs.retain(|a| s.allows(ns, &tag.name, a));
        }
        self.doc.create_element(ns, &tag.name, attrs)
    }
    /// Puts a new element where it belongs, unless it is not kept. Says
    /// whether it is there.
    fn put(&mut self, id: NodeId, place: Place) -> bool {
        let place = self.land(place);
        match self.action(id) {
            Action::Keep => {}
            Action::Remove => return false,
            Action::Unwrap => {
                if let Some(p) = place {
                    self.moved.insert(id, p);
                }
                return false;
            }
        }
        let Some((parent, before)) = place else { return false };
        self.doc.insert(parent, id, before);
        true
    }

    fn insert_foreign(&mut self, tag: &Tag, ns: Namespace) -> NodeId {
        let place = self.appropriate_place(None);
        let id = self.make(ns, tag);
        let there = self.put(id, place);
        self.stack.push(id);
        if there && !self.custom.is_empty() && ns == Html && (self.custom.contains(&tag.name) || self.doc.attr(id, "is").is_some_and(|i| self.custom.contains(i))) {
            self.made.push(id);
        }
        id
    }
    fn insert_html(&mut self, tag: &Tag) -> NodeId {
        let id = self.insert_foreign(tag, Html);
        let control = matches!(tag.name.as_str(), "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea" | "img");
        if let Some(form) = self.form.filter(|_| control && !self.in_template_contents()) {
            if self.doc.form_of(id).is_none() && self.doc.attr(id, "form").is_none() && self.doc.root(id) == self.doc.root(form) {
                self.doc.loose.push((id, form));
            }
        }
        id
    }
    fn insert_named(&mut self, name: &str) -> NodeId {
        self.insert_html(&Tag { name: name.into(), ..Default::default() })
    }
    fn insert_void(&mut self, tag: &Tag) {
        self.insert_html(tag);
        self.stack.pop();
    }

    fn insert_char(&mut self, c: char) {
        self.insert_str(c.encode_utf8(&mut [0; 4]));
    }
    fn insert_str(&mut self, s: &str) {
        let place = self.appropriate_place(None);
        let Some((parent, before)) = self.land(place) else { return };
        if parent != self.doc.page {
            self.doc.insert_text(parent, s, before);
        }
    }

    /// Inserts a comment or processing instruction token.
    fn insert_misc(&mut self, token: Token, place: Option<Place>) -> Next {
        let kept = match (&token, &self.sieve) {
            (_, None) => true,
            (Token::Comment(_), Some(s)) => s.comments(),
            (Token::ProcessingInstruction { target, .. }, Some(s)) => s.target(target),
            _ => true,
        };
        if !kept {
            return Done;
        }
        let data = match token {
            Token::Comment(c) => NodeData::Comment(c),
            Token::ProcessingInstruction { target, data } => NodeData::ProcessingInstruction { target: target.into(), data },
            _ => unreachable!(),
        };
        let place = place.unwrap_or_else(|| self.appropriate_place(None));
        let Some((parent, before)) = self.land(place) else { return Done };
        let id = self.doc.create(data);
        self.doc.insert(parent, id, before);
        Done
    }

    fn raw_text(&mut self, tag: &Tag, state: State) -> Next {
        self.insert_html(tag);
        self.tok.state = state;
        self.original_mode = self.mode;
        self.mode = Mode::Text;
        Done
    }

    fn merge_attrs(&mut self, id: NodeId, tag: Tag) {
        let sieve = self.sieve.clone();
        for a in tag.attrs {
            let of = self.doc.element(id).map(|e| (e.ns, e.name.as_str()));
            if let (Some(s), Some((ns, name))) = (&sieve, of) {
                if !s.allows(ns, name, &a) {
                    continue;
                }
            }
            if self.doc.attr(id, &a.name).is_none() {
                self.doc.set_attr(id, &a.name, &a.value);
            }
        }
    }

    fn reset_insertion_mode(&mut self) {
        for i in (0..self.stack.len()).rev() {
            let last = i == 0;
            let node = if last { self.context.unwrap_or(self.stack[0]) } else { self.stack[i] };
            let e = self.doc.element(node).unwrap();
            if e.ns == Html {
                self.mode = match e.name.as_str() {
                    "td" | "th" if !last => Mode::InCell,
                    "tr" => Mode::InRow,
                    "tbody" | "thead" | "tfoot" => Mode::InTableBody,
                    "caption" => Mode::InCaption,
                    "colgroup" => Mode::InColumnGroup,
                    "table" => Mode::InTable,
                    "template" => *self.template_modes.last().unwrap(),
                    "head" if !last => Mode::InHead,
                    "body" => Mode::InBody,
                    "frameset" => Mode::InFrameset,
                    "html" if self.head.is_none() => Mode::BeforeHead,
                    "html" => Mode::AfterHead,
                    _ if last => Mode::InBody,
                    _ => continue,
                };
                return;
            } else if last {
                self.mode = Mode::InBody;
            }
        }
    }

    // ---- dispatch -----------------------------------------------------

    fn is_mathml_text_ip(&self, id: NodeId) -> bool {
        self.doc
            .element(id)
            .is_some_and(|e| e.ns == MathMl && matches!(e.name.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext"))
    }
    fn is_html_ip(&self, id: NodeId) -> bool {
        self.doc.element(id).is_some_and(|e| match e.ns {
            Svg => matches!(e.name.as_str(), "foreignObject" | "desc" | "title"),
            MathMl => {
                e.name == "annotation-xml"
                    && e.attr("encoding").is_some_and(|v| {
                        v.eq_ignore_ascii_case("text/html") || v.eq_ignore_ascii_case("application/xhtml+xml")
                    })
            }
            _ => false,
        })
    }

    fn dispatch(&mut self, token: Token) -> Next {
        let html = match self.adjusted_current() {
            None => true,
            Some(n) => {
                let e = self.doc.element(n).unwrap();
                let start = match &token {
                    Token::Start(t) => Some(t.name.as_str()),
                    _ => None,
                };
                let is_char = matches!(token, Token::Char(_));
                e.ns == Html
                    || token == Token::Eof
                    || (self.is_mathml_text_ip(n)
                        && (is_char || start.is_some_and(|s| !matches!(s, "mglyph" | "malignmark"))))
                    || (e.ns == MathMl && e.name == "annotation-xml" && start == Some("svg"))
                    || (self.is_html_ip(n) && (is_char || start.is_some()))
            }
        };
        if html {
            self.process(self.mode, token)
        } else {
            self.foreign_content(token)
        }
    }

    fn process(&mut self, mode: Mode, token: Token) -> Next {
        match mode {
            Mode::Initial => self.initial(token),
            Mode::BeforeHtml => self.before_html(token),
            Mode::BeforeHead => self.before_head(token),
            Mode::InHead => self.in_head(token),
            Mode::InHeadNoscript => self.in_head_noscript(token),
            Mode::AfterHead => self.after_head(token),
            Mode::InBody => self.in_body(token),
            Mode::Text => self.text(token),
            Mode::InTable => self.in_table(token),
            Mode::InTableText => self.in_table_text(token),
            Mode::InCaption => self.in_caption(token),
            Mode::InColumnGroup => self.in_column_group(token),
            Mode::InTableBody => self.in_table_body(token),
            Mode::InRow => self.in_row(token),
            Mode::InCell => self.in_cell(token),
            Mode::InTemplate => self.in_template(token),
            Mode::AfterBody => self.after_body(token),
            Mode::InFrameset => self.in_frameset(token),
            Mode::AfterFrameset => self.after_frameset(token),
            Mode::AfterAfterBody => self.after_after_body(token),
            Mode::AfterAfterFrameset => self.after_after_frameset(token),
        }
    }

    fn stop(&mut self) -> Next {
        self.done = true;
        Done
    }

    // ---- insertion modes ----------------------------------------------

    fn initial(&mut self, token: Token) -> Next {
        match token {
            Token::Char(c) if is_ws(c) => Done,
            Token::Comment(_) | Token::ProcessingInstruction { .. } => {
                self.insert_misc(token, Some((self.doc.page, None)))
            }
            Token::Doctype(d) => {
                self.doc.quirks = quirks::from_doctype(&d);
                let node = self.doc.create(NodeData::Doctype(Box::new(rustium_dom::Doctype {
                    name: d.name.unwrap_or_default(),
                    public_id: d.public_id.unwrap_or_default(),
                    system_id: d.system_id.unwrap_or_default(),
                })));
                self.doc.append(self.doc.page, node);
                self.mode = Mode::BeforeHtml;
                Done
            }
            t => {
                self.doc.quirks = if self.modern { QuirksMode::NoQuirks } else { QuirksMode::Quirks };
                self.mode = Mode::BeforeHtml;
                Reprocess(t)
            }
        }
    }

    fn before_html(&mut self, token: Token) -> Next {
        let (tag, rest) = match token {
            Token::Doctype(_) => return Done,
            Token::Comment(_) | Token::ProcessingInstruction { .. } => {
                return self.insert_misc(token, Some((self.doc.page, None)))
            }
            Token::Char(c) if is_ws(c) => return Done,
            Token::Start(t) if t.name == "html" => (t, None),
            Token::End(t) if !matches!(t.name.as_str(), "head" | "body" | "html" | "br") => return Done,
            t => (Tag { name: "html".into(), ..Default::default() }, Some(t)),
        };
        let custom = !self.custom.is_empty() && tag.attr("is").is_some_and(|i| self.custom.contains(i));
        let id = self.make(Html, &tag);
        if self.action(id) == Action::Keep {
            self.doc.append(self.doc.page, id);
        }
        self.stack.push(id);
        self.made.extend(custom.then_some(id));
        self.mode = Mode::BeforeHead;
        rest.map_or(Done, Reprocess)
    }

    fn before_head(&mut self, token: Token) -> Next {
        match token {
            Token::Char(c) if is_ws(c) => Done,
            Token::Comment(_) | Token::ProcessingInstruction { .. } => self.insert_misc(token, None),
            Token::Doctype(_) => Done,
            Token::Start(ref t) if t.name == "html" => self.in_body(token),
            Token::Start(ref t) if t.name == "head" => {
                self.head = Some(self.insert_html(t));
                self.mode = Mode::InHead;
                Done
            }
            Token::End(ref t) if !matches!(t.name.as_str(), "head" | "body" | "html" | "br") => Done,
            t => {
                self.head = Some(self.insert_named("head"));
                self.mode = Mode::InHead;
                Reprocess(t)
            }
        }
    }

    fn in_head(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => {
                self.insert_char(*c);
                return Done;
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Doctype(_) => return Done,
            Token::Start(t) => match t.name.as_str() {
                "html" => return self.in_body(token),
                "base" | "basefont" | "bgsound" | "link" | "meta" => {
                    self.insert_void(t);
                    return Done;
                }
                "title" => return self.raw_text(t, State::Rcdata),
                "noscript" if !self.scripting => {
                    self.insert_html(t);
                    self.mode = Mode::InHeadNoscript;
                    return Done;
                }
                "noscript" | "noframes" | "style" => return self.raw_text(t, State::Rawtext),
                "script" => return self.raw_text(t, State::ScriptData),
                "template" => {
                    if !self.start_patch(t) {
                        let host = self.shadow_host(t).filter(|_| self.shadow_roots);
                        let id = self.insert_html(t);
                        if let Some(host) = host {
                            self.declare_shadow(id, host);
                        }
                    }
                    self.active.push(Formatting::Marker);
                    self.frameset_ok = false;
                    self.mode = Mode::InTemplate;
                    self.template_modes.push(Mode::InTemplate);
                    return Done;
                }
                "head" => return Done,
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "head" => {
                    self.stack.pop();
                    self.mode = Mode::AfterHead;
                    return Done;
                }
                "body" | "html" | "br" => {}
                "template" => {
                    if self.on_stack("template") {
                        self.generate_all_implied_end_tags_thoroughly();
                        self.close_template();
                    }
                    return Done;
                }
                _ => return Done,
            },
            _ => {}
        }
        self.stack.pop();
        self.mode = Mode::AfterHead;
        Reprocess(token)
    }

    /// The element that a template with `shadowrootmode` makes a shadow root for.
    fn shadow_host(&self, tag: &Tag) -> Option<NodeId> {
        let mode = tag.attr("shadowrootmode")?;
        if !mode.eq_ignore_ascii_case("open") && !mode.eq_ignore_ascii_case("closed") {
            return None;
        }
        let host = self.stack.last().copied().filter(|n| self.stack.len() > 1 && !self.moved.contains_key(n))?;
        self.doc.element(host).filter(|e| e.shadow.is_none() && can_host_shadow(e)).map(|_| host)
    }
    /// Turns a template with `shadowrootmode` into its parent's shadow root.
    fn declare_shadow(&mut self, template: NodeId, host: NodeId) {
        let e = self.doc.element(template).cloned();
        let attr = |name: &str| e.as_ref().and_then(|e| e.attr(name));
        let Some(open) = attr("shadowrootmode").map(|m| m.eq_ignore_ascii_case("open")) else { return };
        if self.action(template) != Action::Keep {
            return;
        }
        let root = self.doc.attach_shadow(Shadow {
            host,
            open,
            delegates_focus: attr("shadowrootdelegatesfocus").is_some(),
            manual_slots: attr("shadowrootslotassignment").is_some_and(|v| v.eq_ignore_ascii_case("manual")),
            clonable: attr("shadowrootclonable").is_some(),
            serializable: attr("shadowrootserializable").is_some(),
            declared: true,
            no_registry: attr("shadowrootcustomelementregistry").is_some(),
            reference: attr("shadowrootreferencetarget").map(str::to_string),
        });
        self.doc.detach(template);
        if let Some(e) = self.doc.element_mut(template) {
            e.template = Some(root);
        }
    }

    fn close_template(&mut self) {
        let last = self.stack.iter().rev().copied().find(|&n| self.is(n, "template"));
        self.pop_until(&["template"]);
        if let Some(i) = self.patches.iter().position(|p| Some(p.template) == last) {
            let p = self.patches.remove(i);
            self.end_patch(p);
        }
        self.clear_active_to_marker();
        self.template_modes.pop();
        self.reset_insertion_mode();
    }

    fn in_head_noscript(&mut self, token: Token) -> Next {
        match &token {
            Token::Doctype(_) => return Done,
            Token::Char(c) if is_ws(*c) => return self.in_head(token),
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.in_head(token),
            Token::Start(t) => match t.name.as_str() {
                "html" => return self.in_body(token),
                "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style" => return self.in_head(token),
                "head" | "noscript" => return Done,
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "noscript" => {
                    self.stack.pop();
                    self.mode = Mode::InHead;
                    return Done;
                }
                "br" => {}
                _ => return Done,
            },
            _ => {}
        }
        self.stack.pop();
        self.mode = Mode::InHead;
        Reprocess(token)
    }

    fn after_head(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => {
                self.insert_char(*c);
                return Done;
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Doctype(_) => return Done,
            Token::Start(t) => match t.name.as_str() {
                "html" => return self.in_body(token),
                "body" => {
                    self.insert_html(t);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                    return Done;
                }
                "frameset" => {
                    self.insert_html(t);
                    self.mode = Mode::InFrameset;
                    return Done;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
                | "title" => {
                    let head = self.head.expect("head element pointer is set after head");
                    self.stack.push(head);
                    let r = self.in_head(token);
                    self.stack.retain(|&n| n != head);
                    return r;
                }
                "head" => return Done,
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "template" => return self.in_head(token),
                "body" | "html" | "br" => {}
                _ => return Done,
            },
            _ => {}
        }
        self.insert_named("body");
        self.frameset_ok = true;
        self.mode = Mode::InBody;
        Reprocess(token)
    }

    fn in_body(&mut self, token: Token) -> Next {
        match token {
            Token::Char('\0') => Done,
            Token::Char(c) => {
                self.reconstruct_formatting();
                self.insert_char(c);
                let more = if self.mode == Mode::InBody { self.tok.plain_run() } else { String::new() };
                if !more.is_empty() {
                    self.insert_str(&more);
                }
                if !is_ws(c) || !more.chars().all(is_ws) {
                    self.frameset_ok = false;
                }
                Done
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => self.insert_misc(token, None),
            Token::Doctype(_) => Done,
            Token::Eof if !self.template_modes.is_empty() => self.in_template(token),
            Token::Eof => self.stop(),
            Token::Start(tag) => self.in_body_start(tag),
            Token::End(tag) => self.in_body_end(tag),
        }
    }

    fn in_body_start(&mut self, tag: Tag) -> Next {
        match tag.name.as_str() {
            "html" => {
                if !self.on_stack("template") {
                    self.merge_attrs(self.stack[0], tag);
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
            | "title" => return self.in_head(Token::Start(tag)),
            "body" => {
                if self.stack.len() > 1 && self.is(self.stack[1], "body") && !self.on_stack("template") {
                    self.frameset_ok = false;
                    self.merge_attrs(self.stack[1], tag);
                }
            }
            "frameset" => {
                if self.stack.len() > 1 && self.is(self.stack[1], "body") && self.frameset_ok {
                    self.doc.detach(self.stack[1]);
                    self.stack.truncate(1);
                    self.insert_html(&tag);
                    self.mode = Mode::InFrameset;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl"
            | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "main" | "menu" | "nav"
            | "ol" | "p" | "search" | "section" | "summary" | "ul" => {
                self.close_p_in_button_scope();
                self.insert_html(&tag);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_p_in_button_scope();
                if self.is_any(self.current(), HEADINGS) {
                    self.stack.pop();
                }
                self.insert_html(&tag);
            }
            "pre" | "listing" => {
                self.close_p_in_button_scope();
                self.insert_html(&tag);
                self.skip_newline = true;
                self.frameset_ok = false;
            }
            "form" => {
                let in_template = self.in_template_contents();
                if self.form.is_none() || in_template {
                    self.close_p_in_button_scope();
                    let id = self.insert_html(&tag);
                    if !in_template {
                        self.form = Some(id);
                    }
                }
            }
            "li" | "dd" | "dt" => {
                self.frameset_ok = false;
                let closes: &[&str] = if tag.name == "li" { &["li"] } else { &["dd", "dt"] };
                for i in (0..self.stack.len()).rev() {
                    let node = self.stack[i];
                    if self.is_any(node, closes) {
                        let name = self.doc.element(node).unwrap().name.clone();
                        self.generate_implied_end_tags(&name);
                        self.pop_until(&[&name]);
                        break;
                    }
                    if self.node_is_special(node) && !self.is_any(node, &["address", "div", "p"]) {
                        break;
                    }
                }
                self.close_p_in_button_scope();
                self.insert_html(&tag);
            }
            "plaintext" => {
                self.close_p_in_button_scope();
                self.insert_html(&tag);
                self.tok.state = State::Plaintext;
            }
            "button" => {
                if self.in_scope("button", Scope::Default) {
                    self.generate_implied_end_tags("");
                    self.pop_until(&["button"]);
                }
                self.reconstruct_formatting();
                self.insert_html(&tag);
                self.frameset_ok = false;
            }
            "a" => {
                if let Some((_, old)) = self.active_since_marker("a") {
                    self.adoption_agency("a");
                    if let Some(i) = self.active_index(old) {
                        self.active.remove(i);
                    }
                    self.stack.retain(|&n| n != old);
                }
                self.reconstruct_formatting();
                let id = self.insert_html(&tag);
                self.push_active(id, tag);
            }
            "b" | "big" | "code" | "em" | "font" | "i" | "s" | "small" | "strike" | "strong" | "tt" | "u" => {
                self.reconstruct_formatting();
                let id = self.insert_html(&tag);
                self.push_active(id, tag);
            }
            "nobr" => {
                self.reconstruct_formatting();
                if self.in_scope("nobr", Scope::Default) {
                    self.adoption_agency("nobr");
                    self.reconstruct_formatting();
                }
                let id = self.insert_html(&tag);
                self.push_active(id, tag);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct_formatting();
                self.insert_html(&tag);
                self.active.push(Formatting::Marker);
                self.frameset_ok = false;
            }
            "table" => {
                if self.doc.quirks != QuirksMode::Quirks {
                    self.close_p_in_button_scope();
                }
                self.insert_html(&tag);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct_formatting();
                self.insert_void(&tag);
                self.frameset_ok = false;
            }
            "input" => {
                if self.context.is_some_and(|c| self.is(c, "select")) {
                    return Done;
                }
                if self.in_scope("select", Scope::Default) {
                    self.pop_until(&["select"]);
                }
                self.reconstruct_formatting();
                self.insert_void(&tag);
                if !is_hidden_input(&tag) {
                    self.frameset_ok = false;
                }
            }
            "param" | "source" | "track" => self.insert_void(&tag),
            "hr" => {
                self.close_p_in_button_scope();
                if self.in_scope("select", Scope::Default) {
                    self.generate_implied_end_tags("");
                }
                self.insert_void(&tag);
                self.frameset_ok = false;
            }
            "image" => return Reprocess(Token::Start(Tag { name: "img".into(), ..tag })),
            "textarea" => {
                self.frameset_ok = false;
                self.skip_newline = true;
                return self.raw_text(&tag, State::Rcdata);
            }
            "xmp" => {
                self.close_p_in_button_scope();
                self.reconstruct_formatting();
                self.frameset_ok = false;
                return self.raw_text(&tag, State::Rawtext);
            }
            "iframe" => {
                self.frameset_ok = false;
                return self.raw_text(&tag, State::Rawtext);
            }
            "noembed" => return self.raw_text(&tag, State::Rawtext),
            "noscript" if self.scripting => return self.raw_text(&tag, State::Rawtext),
            "select" => {
                if self.context.is_some_and(|c| self.is(c, "select")) {
                    return Done;
                }
                if self.in_scope("select", Scope::Default) {
                    self.pop_until(&["select"]);
                } else {
                    self.reconstruct_formatting();
                    self.insert_html(&tag);
                    self.frameset_ok = false;
                }
            }
            "option" | "optgroup" => {
                if self.in_scope("select", Scope::Default) {
                    self.generate_implied_end_tags(if tag.name == "option" { "optgroup" } else { "" });
                } else if self.current_is("option") {
                    self.stack.pop();
                }
                self.reconstruct_formatting();
                self.insert_html(&tag);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.in_scope("ruby", Scope::Default) {
                    let except = if matches!(tag.name.as_str(), "rp" | "rt") { "rtc" } else { "" };
                    self.generate_implied_end_tags(except);
                }
                self.insert_html(&tag);
            }
            "math" | "svg" => {
                self.reconstruct_formatting();
                let ns = if tag.name == "math" { MathMl } else { Svg };
                self.insert_adjusted_foreign(tag, ns);
            }
            "caption" | "col" | "colgroup" | "frame" | "head" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
            _ => {
                self.reconstruct_formatting();
                self.insert_html(&tag);
            }
        }
        Done
    }

    fn insert_adjusted_foreign(&mut self, mut tag: Tag, ns: Namespace) {
        crate::foreign::adjust_attributes(&mut tag, ns);
        self.insert_foreign(&tag, ns);
        if tag.self_closing {
            self.stack.pop();
        }
    }

    fn in_body_end(&mut self, tag: Tag) -> Next {
        let name = tag.name.as_str();
        match name {
            "template" => return self.in_head(Token::End(tag)),
            "body" | "html" => {
                if self.in_scope("body", Scope::Default) {
                    self.mode = Mode::AfterBody;
                    if name == "html" {
                        return Reprocess(Token::End(tag));
                    }
                }
            }
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details" | "dialog" | "dir"
            | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "listing"
            | "main" | "menu" | "nav" | "ol" | "pre" | "search" | "section" | "select" | "summary" | "ul" => {
                if self.in_scope(name, Scope::Default) {
                    self.generate_implied_end_tags("");
                    self.pop_until(&[name]);
                }
            }
            "form" => {
                if !self.in_template_contents() {
                    let Some(node) = self.form.take() else { return Done };
                    if self.scan_scope(Scope::Default, |n| n == node) {
                        self.generate_implied_end_tags("");
                        self.stack.retain(|&n| n != node);
                    }
                } else if self.in_scope("form", Scope::Default) {
                    self.generate_implied_end_tags("");
                    self.pop_until(&["form"]);
                }
            }
            "p" => {
                if !self.in_scope("p", Scope::Button) {
                    self.insert_named("p");
                }
                self.close_p();
            }
            "li" | "dd" | "dt" => {
                let scope = if name == "li" { Scope::ListItem } else { Scope::Default };
                if self.in_scope(name, scope) {
                    self.generate_implied_end_tags(name);
                    self.pop_until(&[name]);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if self.any_in_scope(HEADINGS, Scope::Default) {
                    self.generate_implied_end_tags("");
                    self.pop_until(HEADINGS);
                }
            }
            "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike" | "strong" | "tt"
            | "u" => self.adoption_agency(name),
            "applet" | "marquee" | "object" => {
                if self.in_scope(name, Scope::Default) {
                    self.generate_implied_end_tags("");
                    self.pop_until(&[name]);
                    self.clear_active_to_marker();
                }
            }
            "br" => return self.in_body_start(Tag { name: "br".into(), ..Default::default() }),
            _ => self.any_other_end_tag(name),
        }
        Done
    }

    fn any_other_end_tag(&mut self, name: &str) {
        for i in (0..self.stack.len()).rev() {
            let node = self.stack[i];
            if self.is(node, name) {
                self.generate_implied_end_tags(name);
                // Implied end tags never pop `node` itself: it is excluded by name.
                self.stack.truncate(i);
                return;
            }
            if self.node_is_special(node) {
                return;
            }
        }
    }

    fn adoption_agency(&mut self, subject: &str) {
        let cur = self.current();
        if self.is(cur, subject) && self.active_index(cur).is_none() {
            self.stack.pop();
            return;
        }
        for _ in 0..8 {
            let Some((fe_active, fe)) = self.active_since_marker(subject) else {
                return self.any_other_end_tag(subject);
            };
            let Some(fe_stack) = self.stack.iter().rposition(|&n| n == fe) else {
                self.active.remove(fe_active);
                return;
            };
            if !self.scan_scope(Scope::Default, |n| n == fe) {
                return;
            }
            let Some(fb_stack) = (fe_stack + 1..self.stack.len()).find(|&i| self.node_is_special(self.stack[i]))
            else {
                self.stack.truncate(fe_stack);
                self.active.remove(fe_active);
                return;
            };
            let furthest = self.stack[fb_stack];
            let ancestor = self.stack[fe_stack - 1];
            let mut bookmark = fe_active;
            let mut last = furthest;
            // What is sanitized away leaves its children where they are, or
            // takes them along.
            let mut held = Some(furthest);
            let mut pending = Vec::new();
            match self.action(furthest) {
                Action::Keep => {}
                Action::Remove => held = None,
                Action::Unwrap => {
                    held = None;
                    pending.push(furthest);
                }
            }
            let mut i = fb_stack;
            let mut inner = 0;
            loop {
                inner += 1;
                i -= 1;
                let node = self.stack[i];
                if node == fe {
                    break;
                }
                let mut entry = self.active_index(node);
                if let (true, Some(a)) = (inner > 3, entry) {
                    self.active.remove(a);
                    if a < bookmark {
                        bookmark -= 1;
                    }
                    entry = None;
                }
                let Some(a) = entry else {
                    self.stack.remove(i);
                    continue;
                };
                let Formatting::Element(slot, tag) = &mut self.active[a] else { unreachable!() };
                let mut attrs = tag.attrs.clone();
                if let Some(s) = &self.sieve {
                    attrs.retain(|a| s.allows(Html, &tag.name, a));
                }
                let clone = self.doc.create_element(Html, &tag.name, attrs);
                *slot = clone;
                self.stack[i] = clone;
                if last == furthest {
                    bookmark = a + 1;
                }
                last = clone;
                let action = self.action(clone);
                if action == Action::Unwrap {
                    pending.push(clone);
                    continue;
                }
                for n in pending.drain(..) {
                    self.moved.insert(n, (clone, None));
                }
                if action == Action::Remove {
                    if let Some(h) = held.take() {
                        self.doc.detach(h);
                    }
                    continue;
                }
                if let Some(h) = held.replace(clone) {
                    self.move_to(h, clone, None);
                }
            }
            let place = self.appropriate_place(Some(ancestor));
            if let Some((parent, before)) = self.land(place) {
                for n in pending {
                    self.moved.insert(n, (parent, before));
                }
                if let Some(h) = held {
                    self.move_to(h, parent, before);
                }
            }

            let fe_active = self.active_index(fe).expect("formatting element is still listed");
            let Formatting::Element(_, tag) = self.active.remove(fe_active) else { unreachable!() };
            if fe_active < bookmark {
                bookmark -= 1;
            }
            let new = self.make(Html, &tag);
            match self.action(new) {
                Action::Unwrap => {
                    let place = self.moved.get(&furthest).copied().unwrap_or((furthest, None));
                    self.moved.insert(new, place);
                }
                Action::Remove => self.doc.reparent_children(furthest, new),
                Action::Keep => {
                    self.doc.reparent_children(furthest, new);
                    if let Some((parent, before)) = self.land((furthest, None)) {
                        self.move_to(new, parent, before);
                    }
                }
            }
            self.active.insert(bookmark, Formatting::Element(new, tag));
            self.stack.retain(|&n| n != fe);
            let fb = self.stack.iter().rposition(|&n| n == furthest).unwrap();
            self.stack.insert(fb + 1, new);
        }
    }

    fn text(&mut self, token: Token) -> Next {
        match token {
            Token::Char(c) => {
                self.insert_char(c);
                let more = self.tok.plain_run();
                if !more.is_empty() {
                    self.insert_str(&more);
                }
                Done
            }
            Token::Eof => {
                self.unclosed = self.stack.pop().filter(|&n| self.doc.element(n).is_some_and(|e| e.name == "script"));
                self.mode = self.original_mode;
                Reprocess(Token::Eof)
            }
            _ => {
                self.script = self.stack.pop().filter(|&n| self.is(n, "script"));
                self.mode = self.original_mode;
                Done
            }
        }
    }

    fn in_table(&mut self, token: Token) -> Next {
        const TABLE_CTX: &[&str] = &["table"];
        match &token {
            Token::Char(_)
                if self.is_any(self.current(), &["table", "tbody", "template", "tfoot", "thead", "tr"]) =>
            {
                self.table_text.clear();
                self.original_mode = self.mode;
                self.mode = Mode::InTableText;
                return Reprocess(token);
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Doctype(_) => return Done,
            Token::Start(t) => match t.name.as_str() {
                "caption" => {
                    self.clear_back_to(TABLE_CTX);
                    self.active.push(Formatting::Marker);
                    self.insert_html(t);
                    self.mode = Mode::InCaption;
                    return Done;
                }
                "colgroup" => {
                    self.clear_back_to(TABLE_CTX);
                    self.insert_html(t);
                    self.mode = Mode::InColumnGroup;
                    return Done;
                }
                "col" => {
                    self.clear_back_to(TABLE_CTX);
                    self.insert_named("colgroup");
                    self.mode = Mode::InColumnGroup;
                    return Reprocess(token);
                }
                "tbody" | "tfoot" | "thead" => {
                    self.clear_back_to(TABLE_CTX);
                    self.insert_html(t);
                    self.mode = Mode::InTableBody;
                    return Done;
                }
                "td" | "th" | "tr" => {
                    self.clear_back_to(TABLE_CTX);
                    self.insert_named("tbody");
                    self.mode = Mode::InTableBody;
                    return Reprocess(token);
                }
                "table" => {
                    if !self.in_scope("table", Scope::Table) {
                        return Done;
                    }
                    self.pop_until(TABLE_CTX);
                    self.reset_insertion_mode();
                    return Reprocess(token);
                }
                "style" | "script" | "template" => return self.in_head(token),
                "input" if is_hidden_input(t) => {
                    self.insert_void(t);
                    return Done;
                }
                "form" => {
                    if self.form.is_none() || self.in_template_contents() {
                        let id = self.insert_html(t);
                        if !self.in_template_contents() {
                            self.form = Some(id);
                        }
                        self.stack.pop();
                    }
                    return Done;
                }
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "table" => {
                    if self.in_scope("table", Scope::Table) {
                        self.pop_until(TABLE_CTX);
                        self.reset_insertion_mode();
                    }
                    return Done;
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead"
                | "tr" => return Done,
                "template" => return self.in_head(token),
                _ => {}
            },
            Token::Eof => return self.in_body(token),
            _ => {}
        }
        self.in_table_anything_else(token)
    }

    fn in_table_anything_else(&mut self, token: Token) -> Next {
        self.foster = true;
        let r = self.in_body(token);
        self.foster = false;
        r
    }

    fn in_table_text(&mut self, token: Token) -> Next {
        match token {
            Token::Char('\0') => Done,
            Token::Char(c) => {
                self.table_text.push(c);
                Done
            }
            t => {
                let text = std::mem::take(&mut self.table_text);
                if text.chars().all(is_ws) {
                    text.chars().for_each(|c| self.insert_char(c));
                } else {
                    for c in text.chars() {
                        self.in_table_anything_else(Token::Char(c));
                    }
                }
                self.mode = self.original_mode;
                Reprocess(t)
            }
        }
    }

    fn in_caption(&mut self, token: Token) -> Next {
        let reprocess = match &token {
            Token::End(t) if t.name == "caption" => false,
            Token::Start(t)
                if matches!(
                    t.name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
                ) =>
            {
                true
            }
            Token::End(t) if t.name == "table" => true,
            Token::End(t)
                if matches!(
                    t.name.as_str(),
                    "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
                ) =>
            {
                return Done
            }
            _ => return self.in_body(token),
        };
        if !self.in_scope("caption", Scope::Table) {
            return Done;
        }
        self.generate_implied_end_tags("");
        self.pop_until(&["caption"]);
        self.clear_active_to_marker();
        self.mode = Mode::InTable;
        if reprocess {
            Reprocess(token)
        } else {
            Done
        }
    }

    fn in_column_group(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => {
                self.insert_char(*c);
                return Done;
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Doctype(_) => return Done,
            Token::Eof => return self.in_body(token),
            Token::Start(t) => match t.name.as_str() {
                "html" => return self.in_body(token),
                "col" => {
                    self.insert_void(t);
                    return Done;
                }
                "template" => return self.in_head(token),
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "colgroup" => {
                    if self.current_is("colgroup") {
                        self.stack.pop();
                        self.mode = Mode::InTable;
                    }
                    return Done;
                }
                "col" => return Done,
                "template" => return self.in_head(token),
                _ => {}
            },
            _ => {}
        }
        if !self.current_is("colgroup") {
            return Done;
        }
        self.stack.pop();
        self.mode = Mode::InTable;
        Reprocess(token)
    }

    fn in_table_body(&mut self, token: Token) -> Next {
        match &token {
            Token::Start(t) => match t.name.as_str() {
                "tr" => {
                    self.clear_back_to(TABLE_SECTIONS);
                    self.insert_html(t);
                    self.mode = Mode::InRow;
                    return Done;
                }
                "th" | "td" => {
                    self.clear_back_to(TABLE_SECTIONS);
                    self.insert_named("tr");
                    self.mode = Mode::InRow;
                    return Reprocess(token);
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                    return self.leave_table_body(token);
                }
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(&t.name, Scope::Table) {
                        self.clear_back_to(TABLE_SECTIONS);
                        self.stack.pop();
                        self.mode = Mode::InTable;
                    }
                    return Done;
                }
                "table" => return self.leave_table_body(token),
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => return Done,
                _ => {}
            },
            _ => {}
        }
        self.in_table(token)
    }

    fn leave_table_body(&mut self, token: Token) -> Next {
        if !self.any_in_scope(TABLE_SECTIONS, Scope::Table) {
            return Done;
        }
        self.clear_back_to(TABLE_SECTIONS);
        self.stack.pop();
        self.mode = Mode::InTable;
        Reprocess(token)
    }

    fn in_row(&mut self, token: Token) -> Next {
        match &token {
            Token::Start(t) => match t.name.as_str() {
                "th" | "td" => {
                    self.clear_back_to(&["tr"]);
                    self.insert_html(t);
                    self.mode = Mode::InCell;
                    self.active.push(Formatting::Marker);
                    return Done;
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" => return self.leave_row(token),
                _ => {}
            },
            Token::End(t) => match t.name.as_str() {
                "tr" => {
                    self.leave_row(token);
                    return Done;
                }
                "table" => return self.leave_row(token),
                "tbody" | "tfoot" | "thead" => {
                    if !self.in_scope(&t.name, Scope::Table) {
                        return Done;
                    }
                    return self.leave_row(token);
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => return Done,
                _ => {}
            },
            _ => {}
        }
        self.in_table(token)
    }

    fn leave_row(&mut self, token: Token) -> Next {
        if !self.in_scope("tr", Scope::Table) {
            return Done;
        }
        self.clear_back_to(&["tr"]);
        self.stack.pop();
        self.mode = Mode::InTableBody;
        Reprocess(token)
    }

    fn in_cell(&mut self, token: Token) -> Next {
        match &token {
            Token::End(t) => match t.name.as_str() {
                "td" | "th" => {
                    if self.in_scope(&t.name, Scope::Table) {
                        self.generate_implied_end_tags("");
                        self.pop_until(&[&t.name]);
                        self.clear_active_to_marker();
                        self.mode = Mode::InRow;
                    }
                    return Done;
                }
                "body" | "caption" | "col" | "colgroup" | "html" => return Done,
                "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if !self.in_scope(&t.name, Scope::Table) {
                        return Done;
                    }
                    return self.close_cell(token);
                }
                _ => {}
            },
            Token::Start(t)
                if matches!(
                    t.name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
                ) =>
            {
                return self.close_cell(token);
            }
            _ => {}
        }
        self.in_body(token)
    }

    fn close_cell(&mut self, token: Token) -> Next {
        self.generate_implied_end_tags("");
        self.pop_until(&["td", "th"]);
        self.clear_active_to_marker();
        self.mode = Mode::InRow;
        Reprocess(token)
    }

    fn in_template(&mut self, token: Token) -> Next {
        let mode = match &token {
            Token::Char(_) | Token::Comment(_) | Token::ProcessingInstruction { .. } | Token::Doctype(_) => {
                return self.in_body(token)
            }
            Token::Start(t) => match t.name.as_str() {
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
                | "title" => return self.in_head(token),
                "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => Mode::InTable,
                "col" => Mode::InColumnGroup,
                "tr" => Mode::InTableBody,
                "td" | "th" => Mode::InRow,
                _ => Mode::InBody,
            },
            Token::End(t) if t.name == "template" => return self.in_head(token),
            Token::End(_) => return Done,
            Token::Eof => {
                if !self.on_stack("template") {
                    return self.stop();
                }
                self.close_template();
                return Reprocess(token);
            }
        };
        self.template_modes.pop();
        self.template_modes.push(mode);
        self.mode = mode;
        Reprocess(token)
    }

    fn after_body(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => return self.in_body(token),
            Token::Comment(_) | Token::ProcessingInstruction { .. } => {
                return self.insert_misc(token, Some((self.stack[0], None)))
            }
            Token::Doctype(_) => return Done,
            Token::Start(t) if t.name == "html" => return self.in_body(token),
            Token::End(t) if t.name == "html" => {
                if self.context.is_none() {
                    self.mode = Mode::AfterAfterBody;
                }
                return Done;
            }
            Token::Eof => return self.stop(),
            _ => {}
        }
        self.mode = Mode::InBody;
        Reprocess(token)
    }

    fn in_frameset(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => self.insert_char(*c),
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Start(t) => match t.name.as_str() {
                "html" => return self.in_body(token),
                "frameset" => {
                    self.insert_html(t);
                }
                "frame" => self.insert_void(t),
                "noframes" => return self.in_head(token),
                _ => {}
            },
            Token::End(t) if t.name == "frameset" && self.stack.len() > 1 => {
                self.stack.pop();
                if self.context.is_none() && !self.current_is("frameset") {
                    self.mode = Mode::AfterFrameset;
                }
            }
            Token::Eof => return self.stop(),
            _ => {}
        }
        Done
    }

    fn after_frameset(&mut self, token: Token) -> Next {
        match &token {
            Token::Char(c) if is_ws(*c) => self.insert_char(*c),
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Start(t) if t.name == "html" => return self.in_body(token),
            Token::Start(t) if t.name == "noframes" => return self.in_head(token),
            Token::End(t) if t.name == "html" => self.mode = Mode::AfterAfterFrameset,
            Token::Eof => return self.stop(),
            _ => {}
        }
        Done
    }

    fn after_after_body(&mut self, token: Token) -> Next {
        match &token {
            Token::Comment(_) | Token::ProcessingInstruction { .. } => {
                self.insert_misc(token, Some((self.doc.page, None)))
            }
            Token::Doctype(_) => self.in_body(token),
            Token::Char(c) if is_ws(*c) => self.in_body(token),
            Token::Start(t) if t.name == "html" => self.in_body(token),
            Token::Eof => self.stop(),
            _ => {
                self.mode = Mode::InBody;
                Reprocess(token)
            }
        }
    }

    fn after_after_frameset(&mut self, token: Token) -> Next {
        match &token {
            Token::Comment(_) | Token::ProcessingInstruction { .. } => {
                self.insert_misc(token, Some((self.doc.page, None)))
            }
            Token::Doctype(_) => self.in_body(token),
            Token::Char(c) if is_ws(*c) => self.in_body(token),
            Token::Start(t) if t.name == "html" => self.in_body(token),
            Token::Start(t) if t.name == "noframes" => self.in_head(token),
            Token::Eof => self.stop(),
            _ => Done,
        }
    }

    // ---- foreign content ----------------------------------------------

    fn foreign_content(&mut self, token: Token) -> Next {
        match token {
            Token::Char('\0') => self.insert_char('\u{fffd}'),
            Token::Char(c) => {
                self.insert_char(c);
                if !is_ws(c) {
                    self.frameset_ok = false;
                }
            }
            Token::Comment(_) | Token::ProcessingInstruction { .. } => return self.insert_misc(token, None),
            Token::Doctype(_) => {}
            Token::Start(ref t) if crate::foreign::breaks_out(t) => return self.break_out(token),
            Token::End(ref t) if matches!(t.name.as_str(), "br" | "p") => return self.break_out(token),
            Token::Start(mut tag) => {
                let ns = self.adjusted_current().and_then(|n| self.doc.element(n)).unwrap().ns;
                if ns == Svg {
                    crate::foreign::adjust_svg_tag_name(&mut tag);
                }
                self.insert_adjusted_foreign(tag, ns);
            }
            Token::End(tag) => {
                for i in (0..self.stack.len()).rev() {
                    let e = self.doc.element(self.stack[i]).unwrap();
                    if e.ns == Html && (i != self.stack.len() - 1 || self.is_patch(self.stack[i])) {
                        return self.process(self.mode, Token::End(tag));
                    }
                    // The root of the stack is never popped (fragment case).
                    if i == 0 {
                        break;
                    }
                    if e.name.eq_ignore_ascii_case(&tag.name) {
                        if e.ns == Svg && e.name == "script" {
                            self.script = Some(self.stack[i]);
                        }
                        self.stack.truncate(i);
                        break;
                    }
                }
            }
            Token::Eof => unreachable!("EOF is always handled by the HTML content rules"),
        }
        Done
    }

    fn break_out(&mut self, token: Token) -> Next {
        while self.stack.len() > 1 {
            let n = self.current();
            if self.doc.element(n).unwrap().ns == Html || self.is_mathml_text_ip(n) || self.is_html_ip(n) {
                break;
            }
            self.stack.pop();
        }
        self.process(self.mode, token)
    }
}

fn is_hidden_input(tag: &Tag) -> bool {
    tag.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
}
