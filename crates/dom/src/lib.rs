//! Arena-backed DOM tree (WHATWG DOM Standard, node tree subset).
//!
//! Nodes are addressed by [`NodeId`] and never freed while the document lives,
//! so ids stay valid after a node has been detached.

use nodes::Nodes;
pub mod quick;
pub mod by_node;
mod nodes;
mod xml;

use std::cell::{Cell, RefCell};
use crate::quick::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Namespace {
    Html,
    MathMl,
    Svg,
    XLink,
    Xml,
    Xmlns,
    /// No namespace, as most attributes have.
    Null,
    /// Any other, by its number in the document's list.
    Other(u16),
}

impl Namespace {
    /// The address of a namespace the engine knows.
    pub fn uri(self) -> Option<&'static str> {
        Some(match self {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::XLink => "http://www.w3.org/1999/xlink",
            Namespace::Xml => "http://www.w3.org/XML/1998/namespace",
            Namespace::Xmlns => "http://www.w3.org/2000/xmlns/",
            Namespace::Null | Namespace::Other(_) => return None,
        })
    }
    const KNOWN: [Namespace; 6] =
        [Namespace::Html, Namespace::MathMl, Namespace::Svg, Namespace::XLink, Namespace::Xml, Namespace::Xmlns];
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attribute {
    pub ns: Namespace,
    /// Namespace prefix such as `xlink`.
    pub prefix: Option<Rc<str>>,
    pub name: String,
    pub value: String,
}

impl Attribute {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { ns: Namespace::Null, prefix: None, name: name.into(), value: value.into() }
    }
    /// The name with its prefix.
    pub fn qualified(&self) -> String {
        match &self.prefix {
            Some(p) => format!("{p}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Element {
    pub ns: Namespace,
    pub prefix: Option<Rc<str>>,
    pub name: String,
    pub attrs: Vec<Attribute>,
    /// The name of the customized built-in element that it was made as.
    pub is: Option<Rc<str>>,
    /// The shadow root, for elements that host one.
    pub shadow: Option<NodeId>,
    /// The template contents fragment, for HTML `template` elements.
    pub template: Option<NodeId>,
    /// The image source chosen from `srcset` or `<picture>`, as in
    /// `HTMLImageElement.currentSrc`.
    pub current_src: Option<String>,
    /// How far the choice of an image has come, for `<img>`.
    pub wanted: Option<Box<Wanted>>,
    pub state: ControlState,
    /// How a `<select>` and its picker are drawn: `BASE_SELECT`,
    /// `BASE_PICKER` and `PICKING`.
    pub look: Cell<u8>,
    /// Attributes that animations of SVG show other values of.
    pub shown: Option<Rc<[(Rc<str>, String)]>>,
    /// Made when somebody asks. Whoever changes `attrs` has to `rename`.
    names: std::cell::OnceCell<Names>,
}
/// Hashes a name without regard to case. `kind` keeps classes, IDs, element
/// and attribute names apart. Never 0.
pub fn name_hash(kind: u8, s: &str) -> u32 {
    let mut h = 0x811c_9dc5u32 ^ kind as u32;
    for b in s.bytes() {
        h = (h ^ b.to_ascii_lowercase() as u32).wrapping_mul(0x0100_0193);
    }
    (h ^ h >> 15).max(1)
}
pub const TYPE: u8 = 1;
pub const ATTRIBUTE: u8 = 2;
pub const CLASS: u8 = 3;
pub const ID: u8 = 4;
/// Not names, but as telling: the outermost element, and links.
pub const ROOT: u32 = 1 << 31 | 1;
pub const LINK: u32 = 1 << 31 | 2;

/// The hashes of all that selectors can find an element by, and for classes
/// where in the attribute they are.
#[derive(Clone, Debug)]
struct Names {
    all: Box<[u32]>,
    places: Box<[(u32, u32)]>,
}

/// What an `<img>` is up to.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    /// The image that will take the place of the current one.
    pub next: Option<String>,
    /// Something has changed that has not been looked at yet.
    pub due: bool,
    /// Only the viewport has changed, so failures do not count.
    pub quiet: bool,
    /// How often another image was wanted.
    pub turn: u32,
    /// The first of these turns that still means the same image.
    pub since: u32,
    /// Someone wants to know when that happens, or when it is there.
    pub heard: bool,
    /// The width that `sizes=auto` stood for the last time.
    pub width: Option<f32>,
}
/// `appearance: base-select` applies to the box of the select.
pub const BASE_SELECT: u8 = 1;
/// It applies to the picker too, or the select shows its options in a list.
pub const BASE_PICKER: u8 = 2;
/// The options of a drop-down are on the screen.
pub const PICKING: u8 = 4;

/// The flag of custom elements that are form controls.
pub const ASSOCIATED: u32 = 1 << 19;

/// The state of a form control where it differs from its attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlState {
    /// Set once the value has been edited ("dirty value flag").
    pub value: Option<String>,
    /// Set once checkedness or selectedness has been changed.
    pub checked: Option<bool>,
    pub indeterminate: bool,
    /// States that selectors ask for, and what form validation has noted.
    pub flags: u32,
    /// The states that a custom element has given itself.
    pub custom: Option<Rc<[String]>>,
    /// Shown above the page: 1 for an open popover, 2 for a modal dialog.
    pub layer: u8,
    /// 1 for what the user shows interest in, 2 for what that is about.
    pub interest: u8,
    /// Start and end of the selected text in UTF-16 units, and whether the
    /// caret is at its start (1) or end (2).
    pub selection: (u32, u32, u8),
    /// `SOFT_CHECK` and `BLANK`.
    pub soft: u8,
    /// A policy forbids what the `style` attribute says.
    pub style_off: bool,
    /// A script wrote that attribute through `style`, which no policy forbids.
    pub style_own: bool,
    /// An alternative style sheet that has been chosen.
    pub chosen: bool,
    /// What the element shows is not loaded before it comes near the viewport.
    pub deferred: bool,
    /// The image could not be shown.
    pub broken: bool,
    /// An `<object>` or `<embed>` has a document in it, or this `<svg>` is
    /// the root of such a document.
    pub framed: bool,
    /// An EditContext hears of what is typed into the element.
    pub edited: bool,
    /// What the `nonce` attribute was before it was hidden.
    pub nonce: Option<String>,
}
/// `checked` follows from other controls: an attribute may still change it.
pub const SOFT_CHECK: u8 = 1;
/// A drop-down `<select>` that shows no option at all.
pub const BLANK: u8 = 4;

impl Element {
    /// Has to follow changes of the attributes.
    pub fn rename(&mut self) {
        self.names.take();
    }
    fn known_names(&self) -> &Names {
        self.names.get_or_init(|| {
            let mut all = Vec::with_capacity(self.attrs.len() + 8);
            all.push((name_hash(TYPE, &self.name), (0, 0)));
            for a in &self.attrs {
                all.push((name_hash(ATTRIBUTE, &a.name), (0, 0)));
                match a.name.as_str() {
                    "class" => {
                        for c in a.value.split_ascii_whitespace() {
                            let at = c.as_ptr() as usize - a.value.as_ptr() as usize;
                            all.push((name_hash(CLASS, c), (at as u32, c.len() as u32)));
                        }
                    }
                    "id" => all.push((name_hash(ID, &a.value), (0, 0))),
                    "href" => all.push((LINK, (0, 0))),
                    _ => {}
                }
            }
            Names { all: all.iter().map(|x| x.0).collect(), places: all.iter().map(|x| x.1).collect() }
        })
    }
    /// The hashes of all that selectors can find it by, without what
    /// animations change.
    pub fn names(&self) -> &[u32] {
        &self.known_names().all
    }
    /// Whether it has a class, whose hash is known.
    pub fn has_class(&self, class: &str, hash: u32, any_case: bool) -> bool {
        if self.shown.is_some() {
            let same = |x: &str| x == class || any_case && x.eq_ignore_ascii_case(class);
            return self.seen("class").is_some_and(|v| v.split_ascii_whitespace().any(same));
        }
        let names = self.known_names();
        names.all.iter().zip(&names.places).any(|(&h, &(at, len))| {
            h == hash
                && len as usize == class.len()
                && self.attr("class").and_then(|v| v.get(at as usize..(at + len) as usize)).is_some_and(|x| x == class || any_case && x.eq_ignore_ascii_case(class))
        })
    }
    /// The `style` attribute, if it counts.
    pub fn inline_style(&self) -> Option<&str> {
        self.attr("style").filter(|_| !self.state.style_off)
    }
    /// The value of an attribute that an animation shows, or its own.
    pub fn seen(&self, name: &str) -> Option<&str> {
        self.shown_value(name).or_else(|| self.attr(name))
    }
    pub fn shown_value(&self, name: &str) -> Option<&str> {
        self.shown.as_ref()?.iter().find(|a| *a.0 == *name).map(|a| a.1.as_str())
    }
    /// All attributes without a namespace, as animations show them.
    pub fn all_seen(&self) -> impl Iterator<Item = (&str, &str)> {
        let own = self.attrs.iter().filter(|a| a.ns == Namespace::Null || a.name == "space");
        let more = self.shown.iter().flat_map(|l| l.iter()).filter(|a| self.attr(&a.0).is_none());
        own.map(|a| (&*a.name, self.shown_value(&a.name).unwrap_or(&a.value))).chain(more.map(|a| (&*a.0, &*a.1)))
    }
    /// Checkedness of an input, or selectedness of an option.
    pub fn is_checked(&self) -> bool {
        self.state.checked.unwrap_or_else(|| {
            self.attr(if self.name == "option" { "selected" } else { "checked" }).is_some()
        })
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.ns == Namespace::Null && a.name == name).map(|a| a.value.as_str())
    }
    /// The name with its prefix.
    pub fn qualified(&self) -> String {
        match &self.prefix {
            Some(p) => format!("{p}:{}", self.name),
            None => self.name.clone(),
        }
    }
    pub fn is_html(&self, name: &str) -> bool {
        self.ns == Namespace::Html && self.name == name
    }
}

type Shows<'a> = &'a dyn Fn(NodeId, &Shadow) -> bool;

/// A shadow root's properties.
#[derive(Clone, Debug)]
pub struct Shadow {
    pub host: NodeId,
    pub open: bool,
    pub delegates_focus: bool,
    /// Slots take the nodes that scripts assign.
    pub manual_slots: bool,
    pub clonable: bool,
    pub serializable: bool,
    /// It came with the markup, and no script has taken it over.
    pub declared: bool,
    /// The markup says that a script will give it a registry of custom
    /// elements.
    pub no_registry: bool,
    /// The ID of the element that references to the host really mean.
    pub reference: Option<String>,
}

#[derive(Clone, Debug)]
pub enum NodeData {
    Document,
    Fragment,
    Shadow(Box<Shadow>),
    Doctype(Box<Doctype>),
    Element(Box<Element>),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: Box<str>, data: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Doctype {
    pub name: String,
    pub public_id: String,
    pub system_id: String,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub data: NodeData,
    /// Where the node was last seen among its parent's children.
    place: Cell<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum QuirksMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

/// Which nodes are in which slot, for the hosts that somebody has asked about.
#[derive(Clone, Debug, Default)]
struct Slots {
    /// The version of the tree that this is about.
    version: u64,
    hosts: HashSet<NodeId>,
    nodes: HashMap<NodeId, Vec<NodeId>>,
    slots: HashMap<NodeId, NodeId>,
}

/// What the document knows about the view transition of an element.
#[derive(Clone, Debug)]
pub struct Scope {
    pub host: NodeId,
    /// The shadow root beside its contents with what shows the transition.
    pub overlay: Option<NodeId>,
    pub types: Vec<Rc<str>>,
    /// Its contents do not count for its size for now, which is this.
    pub size: Option<(f32, f32)>,
}

/// Which nodes have changed in some way that layout could be told about, by
/// how many there were before. The first ones get forgotten.
#[derive(Default, Clone, Debug)]
struct Log {
    start: u64,
    nodes: Vec<NodeId>,
}

#[derive(Clone, Debug)]
pub struct Document {
    nodes: Nodes,
    log: RefCell<Log>,
    /// The document node that parsing, styles and layout are about. There
    /// are others for frames and those that scripts make.
    pub page: NodeId,
    pub quirks: QuirksMode,
    /// Changes with every change of the tree.
    pub version: u64,
    /// The `<?start?>` and `<?marker?>` with each name, also former ones.
    marks: HashMap<String, Vec<NodeId>>,
    /// Whether there ever was an element of MathML.
    pub has_math: bool,
    /// Changes with those that can matter to slots.
    slot_version: u64,
    /// The last answer of `selected_option`, for a version and a `<select>`.
    chosen: std::cell::Cell<(u64, NodeId, Option<NodeId>)>,
    /// What selectors that depend on nothing but the tree found below a node,
    /// for a version: pages ask the same again and again.
    found: RefCell<(u64, HashMap<(NodeId, bool), HashMap<String, Vec<NodeId>>>)>,
    /// Nodes made before this one are being watched: whether the parser has
    /// moved or changed any of them.
    pub watched: u32,
    pub disturbed: bool,
    /// Elements that have had each id, in or out of the tree.
    ids: HashMap<String, Vec<NodeId>>,
    /// The same for each class that some element has or had, in any order.
    classes: HashMap<Box<str>, crate::quick::HashSet<NodeId>>,
    /// Elements that have had each value of `name`.
    named: HashMap<String, Vec<NodeId>>,
    /// How often an element got an `id` or a `name`.
    pub namings: u64,
    namespaces: Vec<String>,
    /// Some element has a shadow root.
    pub has_shadow: bool,
    slots: RefCell<Slots>,
    /// What scripts assigned to slots of `slotAssignment: "manual"` roots.
    pub manual_slots: HashMap<NodeId, Vec<NodeId>>,
    /// Trees of other documents that elements refer to, by address.
    pub externals: HashMap<String, NodeId>,
    /// `marginwidth` and `marginheight` of the frames that documents are in, by document.
    pub margins: HashMap<NodeId, [Option<String>; 2]>,
    /// The `<source>` elements that images have their sizes from.
    pub sized_by: HashMap<NodeId, NodeId>,
    /// Documents that are XML, and the roots of what else belongs to them.
    pub xml: crate::quick::HashSet<NodeId>,
    /// Modal dialogs and open popovers, the topmost last.
    pub top_layer: Vec<NodeId>,
    /// The shadow root beside the contents of the document element, with what
    /// shows a view transition. No page can see it.
    pub overlay: Option<NodeId>,
    /// The types of the view transition that is active.
    pub moving: Option<Vec<Rc<str>>>,
    /// The elements that have a view transition of their own.
    pub scopes: Vec<Scope>,
    /// Controls outside of the form that the parser gave them, with that form.
    pub loose: Vec<(NodeId, NodeId)>,
    /// The fragments with the contents of templates.
    pub inert: HashSet<NodeId>,
    /// Shadow roots whose markup says that they have another registry of
    /// custom elements than their document.
    pub marked: HashSet<NodeId>,
    /// The `template` element of each of these.
    templates: HashMap<NodeId, NodeId>,
    /// The document that these are in.
    pub inert_document: Option<NodeId>,
    /// The text nodes that are CDATA sections.
    pub cdata: HashSet<NodeId>,
    /// Text nodes that the parser has added to, with their text before.
    pub grown: Vec<(NodeId, String)>,
    /// The script that the input of a fragment ended in.
    pub unclosed: Option<NodeId>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

fn index_classes(all: &mut HashMap<Box<str>, crate::quick::HashSet<NodeId>>, value: &str, n: NodeId) {
    for c in value.split_ascii_whitespace() {
        match all.get_mut(c) {
            Some(l) => drop(l.insert(n)),
            None => drop(all.insert(c.into(), HashSet::from_iter([n]))),
        }
    }
}

impl Document {
    pub const ROOT: NodeId = NodeId(0);

    /// Whether a node belongs to a document that is XML.
    pub fn is_in_xml(&self, n: NodeId) -> bool {
        !self.xml.is_empty() && self.xml.contains(&self.composed_root(n))
    }

    pub fn new() -> Self {
        let mut nodes = Nodes::new();
        nodes.push(Node { parent: None, children: Vec::new(), data: NodeData::Document, place: Cell::new(0) });
        Self {
            marks: HashMap::default(),
            has_math: false,
            nodes,
            log: Default::default(),
            page: Self::ROOT,
            quirks: QuirksMode::NoQuirks,
            version: 1,
            slot_version: 1,
            chosen: std::cell::Cell::new((0, NodeId(0), None)),
            found: Default::default(),
            watched: 0,
            disturbed: false,
            ids: HashMap::default(),
            classes: HashMap::default(),
            named: HashMap::default(),
            namings: 0,
            namespaces: Vec::new(),
            has_shadow: false,
            slots: RefCell::default(),
            manual_slots: HashMap::default(),
            externals: HashMap::default(),
            margins: HashMap::default(),
            sized_by: HashMap::default(),
            xml: Default::default(),
            top_layer: Vec::new(),
            overlay: None,
            scopes: Vec::new(),
            moving: None,
            loose: Vec::new(),
            inert: HashSet::default(),
            templates: HashMap::default(),
            inert_document: None,
            cdata: HashSet::default(),
            grown: Vec::new(),
            unclosed: None,
            marked: HashSet::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn create(&mut self, data: NodeData) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        if let NodeData::Element(e) = &data {
            self.has_math |= e.ns == Namespace::MathMl;
            if let Some(t) = e.template {
                self.templates.insert(t, id);
            }
            if let Some(v) = e.attr("id") {
                self.ids.entry(v.to_string()).or_default().push(id);
                self.namings += 1;
            }
            if let Some(v) = e.attr("name") {
                self.named.entry(v.to_string()).or_default().push(id);
                self.namings += 1;
            }
            if let Some(v) = e.attr("class") {
                index_classes(&mut self.classes, v, id);
            }
        }
        self.nodes.push(Node { parent: None, children: Vec::new(), data, place: Cell::new(0) });
        self.note_mark(id);
        id
    }

    /// The namespace with an address.
    pub fn namespace(&mut self, uri: &str) -> Namespace {
        if uri.is_empty() {
            return Namespace::Null;
        }
        if let Some(&n) = Namespace::KNOWN.iter().find(|n| n.uri() == Some(uri)) {
            return n;
        }
        let at = self.namespaces.iter().position(|n| n == uri).unwrap_or_else(|| {
            self.namespaces.push(uri.to_string());
            self.namespaces.len() - 1
        });
        Namespace::Other(at as u16)
    }
    pub fn namespace_uri(&self, ns: Namespace) -> Option<&str> {
        match ns {
            Namespace::Other(i) => self.namespaces.get(i as usize).map(String::as_str),
            n => n.uri(),
        }
    }

    /// The `template` element that a fragment has the contents of.
    pub fn template_of(&self, contents: NodeId) -> Option<NodeId> {
        self.templates.get(&contents).copied().filter(|&n| self.element(n).is_some_and(|e| e.template == Some(contents)))
    }
    /// The contents of all `template` elements.
    pub fn templates(&self) -> Vec<NodeId> {
        let mut all: Vec<NodeId> = self.templates.keys().copied().filter(|&t| self.template_of(t).is_some()).collect();
        all.sort_unstable_by_key(|n| n.0);
        all
    }
    fn keep_inert(&mut self, contents: Option<NodeId>) {
        if contents.is_some() && self.inert_document.is_none() {
            self.inert_document = Some(self.create(NodeData::Document));
        }
        self.inert.extend(contents);
    }
    pub fn create_element(&mut self, ns: Namespace, name: &str, attrs: Vec<Attribute>) -> NodeId {
        let template = (ns == Namespace::Html && name == "template").then(|| self.create(NodeData::Fragment));
        self.keep_inert(template);
        self.create(NodeData::Element(Box::new(Element {
            ns,
            prefix: None,
            name: name.to_string(),
            is: attrs.iter().find(|a| a.name == "is" && a.ns == Namespace::Null && ns == Namespace::Html).map(|a| a.value.as_str().into()),
            look: Cell::new(0),
            shown: None,
            names: Default::default(),
            attrs,
            shadow: None,
            template,
            current_src: None,
            wanted: None,
            state: ControlState::default(),
        })))
    }

    /// Sets an attribute without a namespace.
    /// The address of the script that a `script` element refers to.
    pub fn script_address(&self, id: NodeId) -> Option<&str> {
        let e = self.element(id)?;
        if e.ns == Namespace::Svg { e.attr("href").or_else(|| e.attrs.iter().find(|a| a.ns == Namespace::XLink && a.name == "href").map(|a| a.value.as_str())) } else { e.attr("src") }
    }
    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        self.version += 1;
        self.slot_version += matches!(name, "slot" | "name") as u64;
        self.disturbed |= id.0 < self.watched;
        if name == "id" {
            self.ids.entry(value.to_string()).or_default().push(id);
            self.namings += 1;
        } else if name == "name" {
            self.named.entry(value.to_string()).or_default().push(id);
            self.namings += 1;
        } else if name == "class" {
            index_classes(&mut self.classes, value, id);
        }
        self.log(id);
        let NodeData::Element(e) = &mut self.nodes[id.0 as usize].data else { return };
        e.rename();
        match e.attrs.iter_mut().find(|a| a.ns == Namespace::Null && a.name == name) {
            Some(a) => a.value = value.to_string(),
            None => e.attrs.push(Attribute::new(name, value)),
        }
    }
    /// Sets an attribute of any namespace.
    pub fn set_attr_ns(&mut self, id: NodeId, attr: Attribute) {
        if attr.ns == Namespace::Null && attr.prefix.is_none() {
            return self.set_attr(id, &attr.name, &attr.value);
        }
        self.version += 1;
        let Some(e) = self.element_mut(id) else { return };
        e.rename();
        match e.attrs.iter_mut().find(|a| a.ns == attr.ns && a.name == attr.name) {
            Some(a) => a.value = attr.value,
            None => e.attrs.push(attr),
        }
    }
    /// Removes an attribute and returns it.
    pub fn remove_attr(&mut self, id: NodeId, ns: Namespace, name: &str) -> Option<Attribute> {
        self.log(id);
        let NodeData::Element(e) = &mut self.nodes[id.0 as usize].data else { return None };
        let i = e.attrs.iter().position(|a| a.ns == ns && a.name == name)?;
        let old = e.attrs.remove(i);
        e.rename();
        self.version += 1;
        self.slot_version += matches!(name, "slot" | "name") as u64;
        Some(old)
    }

    /// The element that an address refers to, seen from one in the same tree.
    pub fn referred(&self, from: NodeId, url: &str) -> Option<NodeId> {
        let (url, id) = url.trim().split_once('#')?;
        let root = if url.is_empty() { self.root(from) } else { *self.externals.get(url)? };
        self.by_id(root, id)
    }
    /// The first element in the tree of `root` that has an id.
    pub fn by_id(&self, root: NodeId, id: &str) -> Option<NodeId> {
        let mut list = self.ids.get(id)?.iter().copied().filter(|&n| self.attr(n, "id") == Some(id) && self.root(n) == root);
        let first = list.next()?;
        Some(list.fold(first, |a, b| if self.precedes(b, a) { b } else { a }))
    }

    /// Whether any element could have this `id`.
    pub fn may_have_id(&self, id: &str) -> bool {
        self.ids.contains_key(id)
    }

    /// What was found below `root` for a selector since the last change.
    pub fn found(&self, root: NodeId, first: bool, selector: &str) -> Option<Vec<NodeId>> {
        let found = self.found.borrow();
        (found.0 == self.version).then(|| found.1.get(&(root, first))?.get(selector).cloned()).flatten()
    }
    pub fn remember(&self, root: NodeId, first: bool, selector: &str, nodes: &[NodeId]) {
        let mut found = self.found.borrow_mut();
        if found.0 != self.version {
            found.0 = self.version;
            found.1.clear();
        }
        if found.1.len() < 256 {
            let of = found.1.entry((root, first)).or_default();
            if of.len() < 256 {
                of.insert(selector.to_string(), nodes.to_vec());
            }
        }
    }

    /// Whether any element could have this `id` or `name`.
    pub fn may_be_called(&self, text: &str) -> bool {
        !self.named.is_empty() && self.named.contains_key(text) || self.ids.contains_key(text)
    }

    /// The elements below `root` whose `id` or `name` is `text`, in the order
    /// of the tree, and `None` if too many had it.
    pub fn called(&self, root: NodeId, text: &str) -> Option<Vec<NodeId>> {
        let (a, b) = (self.ids.get(text).map_or(&[][..], |l| l), self.named.get(text).map_or(&[][..], |l| l));
        if a.len() + b.len() > 24.max(self.nodes.left() / 64) {
            return None;
        }
        let mut list: Vec<NodeId> = Vec::new();
        for &n in a.iter().chain(b) {
            if list.len() > 24 {
                return None;
            }
            if !list.contains(&n) && (self.attr(n, "id") == Some(text) || self.attr(n, "name") == Some(text)) && self.root(n) == root {
                let at = list.iter().position(|&o| self.precedes(n, o)).unwrap_or(list.len());
                list.insert(at, n);
            }
        }
        Some(list)
    }

    /// The elements that may have a class or had it once, wherever they are,
    /// if there are few.
    pub fn some_with_class(&self, class: &str) -> Option<impl Iterator<Item = NodeId> + '_> {
        let all = self.classes.get(class);
        all.is_none_or(|a| a.len() <= 48).then(|| all.into_iter().flatten().copied())
    }
    /// The elements below `root` that may have a class, in the order of the
    /// tree, if there are so few that this is quicker than looking at all.
    pub fn with_class(&self, root: NodeId, class: &str) -> Option<Vec<NodeId>> {
        let Some(all) = self.classes.get(class) else { return Some(Vec::new()) };
        if all.len() > 24.max(self.nodes.left() / 64) {
            return None;
        }
        let has = |n: NodeId| self.attr(n, "class").is_some_and(|v| v.split_ascii_whitespace().any(|c| c == class));
        let mut list: Vec<(Vec<usize>, NodeId)> = Vec::new();
        for &n in all.iter().filter(|&&n| n != root && has(n)) {
            let mut path = Vec::new();
            let mut at = n;
            while at != root {
                let Some(p) = self.parent(at) else { break };
                path.push(self.index(at));
                at = p;
            }
            if at == root {
                path.reverse();
                list.push((path, n));
            }
        }
        list.sort_unstable();
        Some(list.into_iter().map(|l| l.1).collect())
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }
    fn log(&self, id: NodeId) {
        let mut l = self.log.borrow_mut();
        l.nodes.push(id);
        if l.nodes.len() > 1 << 15 {
            l.nodes.drain(..1 << 14);
            l.start += 1 << 14;
        }
    }
    /// How many changes there were so far.
    pub fn changes(&self) -> u64 {
        let l = self.log.borrow();
        l.start + l.nodes.len() as u64
    }
    /// The nodes that have changed since there were so many changes, unless
    /// that is not known any more.
    pub fn changed_since(&self, n: u64) -> Option<Vec<NodeId>> {
        let l = self.log.borrow();
        let mut all = l.nodes.get(n.checked_sub(l.start)? as usize..)?.to_vec();
        all.sort_unstable_by_key(|n| n.0);
        all.dedup();
        Some(all)
    }
    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.log(id);
        self.version += 1;
        self.slot_version += 1;
        &mut self.nodes[id.0 as usize]
    }
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.node(id).children
    }
    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.node(id).data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }
    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.node_mut(id).data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id).and_then(|e| e.attr(name))
    }
    /// The current value of an `<input>` or `<textarea>`.
    pub fn control_value(&self, id: NodeId) -> String {
        let Some(e) = self.element(id) else { return String::new() };
        match &e.state.value {
            Some(v) => v.clone(),
            None if e.is_html("textarea") => self.text_content(id),
            None => e.attr("value").unwrap_or("").to_string(),
        }
    }

    /// How many nodes there are, whether in a tree or not.
    pub fn left(&self) -> usize {
        self.nodes.left()
    }
    /// Lets go of nodes for good. They must not be in a tree with others that
    /// stay, and `gone` has to know them.
    pub fn free(&mut self, nodes: &[NodeId], gone: &dyn Fn(NodeId) -> bool) {
        nodes.iter().for_each(|n| self.nodes.free(n.0 as usize));
        let stays = |n: &NodeId| !gone(*n);
        let tidy = |l: &mut Vec<NodeId>| {
            l.retain(stays);
            !l.is_empty()
        };
        self.ids.retain(|_, l| tidy(l));
        self.named.retain(|_, l| tidy(l));
        self.marks.retain(|_, l| tidy(l));
        self.classes.retain(|_, l| {
            l.retain(stays);
            !l.is_empty()
        });
        self.manual_slots.retain(|n, l| {
            l.retain(stays);
            stays(n)
        });
        self.margins.retain(|n, _| stays(n));
        self.sized_by.retain(|a, b| stays(a) && stays(b));
        self.xml.retain(stays);
        self.inert.retain(stays);
        self.templates.retain(|t, n| stays(t) && stays(n));
        self.marked.retain(stays);
        self.cdata.retain(stays);
        self.loose.retain(|l| stays(&l.0) && stays(&l.1));
        self.grown.retain(|l| stays(&l.0));
        self.found.borrow_mut().1.clear();
        self.slots.take();
    }

    /// All elements that there are, whether in a tree or not.
    pub fn elements(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.numbers().map(NodeId)
    }

    /// The element that a reference to `n` means: `n` itself, or what the
    /// reference target of its shadow root names.
    pub fn aim(&self, mut n: NodeId) -> Option<NodeId> {
        while let Some(root) = self.element(n).and_then(|e| e.shadow) {
            let Some(id) = self.shadow(root).and_then(|s| s.reference.as_deref()) else { break };
            n = self.by_id(root, id).filter(|_| !id.is_empty())?;
        }
        Some(n)
    }
    /// All nodes that may refer to `n`, in the order of the trees: those of
    /// its own tree, and of the trees around it if references get in here.
    pub fn around(&self, n: NodeId) -> Vec<NodeId> {
        let own = self.root(n);
        let mut top = own;
        while let Some(s) = self.shadow(top).filter(|s| s.reference.is_some()) {
            top = self.root(s.host);
        }
        if top == own {
            return self.descendants(own).collect();
        }
        let (mut out, mut stack) = (Vec::new(), vec![top]);
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.children(n).iter().rev());
            stack.extend(self.element(n).and_then(|e| e.shadow));
        }
        out
    }

    /// The form that a control belongs to.
    pub fn form_of(&self, n: NodeId) -> Option<NodeId> {
        if let Some(id) = self.attr(n, "form") {
            if self.is_connected(n) {
                let named = self.by_id(self.root(n), id).filter(|_| !id.is_empty());
                return named.and_then(|f| self.aim(f)).filter(|&f| self.is_html(f, "form"));
            }
        }
        let given = self.loose.iter().find(|l| l.0 == n).map(|l| l.1);
        given.or_else(|| std::iter::successors(self.parent(n), |&p| self.parent(p)).find(|&p| self.is_html(p, "form")))
    }

    /// The level of a heading, with the offsets of what it is in.
    pub fn heading_level(&self, n: NodeId) -> Option<i32> {
        let e = self.element(n).filter(|e| e.ns == Namespace::Html)?;
        let own = match e.name.as_bytes() {
            [b'h', d @ b'1'..=b'6'] => (d - b'0') as i32,
            _ => return None,
        };
        let mut offset = 0;
        for m in std::iter::successors(Some(n), |&m| self.composed_parent(m)) {
            let Some(e) = self.element(m).filter(|e| e.ns == Namespace::Html) else { continue };
            offset += e.attr("headingoffset").and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(0).clamp(0, 8);
            if e.attr("headingreset").is_some() {
                break;
            }
        }
        Some((own + offset).min(9))
    }

    /// Whether text in an element goes from right to left (its
    /// "directionality").
    pub fn is_rtl(&self, n: NodeId) -> bool {
        for m in std::iter::successors(Some(n), |&m| self.composed_parent(m)) {
            let Some(e) = self.element(m).filter(|e| e.ns == Namespace::Html) else { continue };
            let dir = e.attr("dir").unwrap_or("");
            if dir.eq_ignore_ascii_case("ltr") {
                return false;
            } else if dir.eq_ignore_ascii_case("rtl") {
                return true;
            } else if dir.eq_ignore_ascii_case("auto") || e.name == "bdi" {
                return self.text_direction(m).unwrap_or(false);
            } else if e.name == "input" && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("tel")) {
                return false;
            }
        }
        false
    }

    /// The direction of the first text in an element that has one.
    fn text_direction(&self, n: NodeId) -> Option<bool> {
        let e = self.element(n)?;
        if e.is_html("textarea") {
            return first_strong(&self.control_value(n));
        }
        if e.is_html("input") {
            let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
            let no_text = ["checkbox", "radio", "number", "range", "color", "date", "month", "week", "time", "datetime-local", "file", "image"];
            return first_strong(&self.control_value(n)).filter(|_| !no_text.contains(&ty.as_str()));
        }
        if e.is_html("slot") && self.shadow(self.root(n)).is_some() {
            return self.slotted(n).into_iter().find_map(|m| match &self.node(m).data {
                NodeData::Text(t) => first_strong(t),
                NodeData::Element(e) if has_own_direction(e) => None,
                _ => self.text_direction(m),
            });
        }
        let mut todo: Vec<NodeId> = self.children(n).iter().rev().copied().collect();
        while let Some(m) = todo.pop() {
            match &self.node(m).data {
                NodeData::Text(t) => {
                    if let Some(d) = first_strong(t) {
                        return Some(d);
                    }
                }
                NodeData::Element(e) => {
                    if has_own_direction(e) {
                        continue;
                    }
                    if let Some(s) = self.shadow(self.root(m)).filter(|_| e.is_html("slot")) {
                        return Some(self.is_rtl(s.host));
                    }
                    todo.extend(self.children(m).iter().rev());
                }
                _ => {}
            }
        }
        None
    }

    pub fn is_checked(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(Element::is_checked)
    }

    /// The options of a `<select>`, in order.
    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        fn walk(doc: &Document, n: NodeId, grouped: bool, out: &mut Vec<NodeId>) {
            for &c in doc.children(n) {
                let Some(e) = doc.element(c) else { continue };
                let html = e.ns == Namespace::Html;
                match e.name.as_str() {
                    "option" if html => out.push(c),
                    "select" | "hr" | "datalist" | "selectedcontent" if html => {}
                    "optgroup" if html => {
                        if !grouped {
                            walk(doc, c, true, out);
                        }
                    }
                    _ => walk(doc, c, grouped, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(self, select, false, &mut out);
        out
    }
    /// The `<select>` that an option belongs to, or that a new option inside
    /// of `n` would belong to.
    pub fn select_around(&self, n: NodeId) -> Option<NodeId> {
        let mut grouped = false;
        for p in std::iter::successors(Some(n), |&p| self.parent(p)) {
            let Some(e) = self.element(p).filter(|e| e.ns == Namespace::Html) else { continue };
            match e.name.as_str() {
                "select" => return Some(p),
                "option" | "hr" | "datalist" | "selectedcontent" => return None,
                "optgroup" if std::mem::replace(&mut grouped, true) => return None,
                _ => {}
            }
        }
        None
    }
    /// The group that an option is in, wherever that is.
    pub fn option_group(&self, o: NodeId) -> Option<NodeId> {
        let p = std::iter::successors(self.parent(o), |&p| self.parent(p))
            .find(|&p| ["option", "optgroup", "select", "hr", "datalist"].iter().any(|t| self.is_html(p, t)))?;
        let nested = || {
            let up = std::iter::successors(self.parent(p), |&p| self.parent(p));
            up.take_while(|&p| !self.is_html(p, "select")).any(|p| self.is_html(p, "optgroup"))
        };
        (self.is_html(p, "optgroup") && !nested()).then_some(p)
    }
    /// Whether an option cannot be chosen, itself or with its group.
    pub fn option_disabled(&self, o: NodeId) -> bool {
        self.attr(o, "disabled").is_some() || self.option_group(o).is_some_and(|g| self.attr(g, "disabled").is_some())
    }
    /// The options of a `<select>` that are chosen.
    pub fn chosen_options(&self, select: NodeId) -> Vec<NodeId> {
        if self.is_list_box(select) {
            if self.attr(select, "multiple").is_none() {
                return self.options(select).into_iter().rev().find(|&o| self.is_checked(o)).into_iter().collect();
            }
            self.options(select).into_iter().filter(|&o| self.is_checked(o)).collect()
        } else {
            self.selected_option(select).into_iter().collect()
        }
    }
    /// The text of an option, without that of scripts in it.
    pub fn option_text(&self, o: NodeId) -> String {
        fn walk(doc: &Document, n: NodeId, out: &mut String) {
            for &c in doc.children(n) {
                match &doc.node(c).data {
                    NodeData::Text(t) => out.push_str(t),
                    NodeData::Element(e) if matches!((e.ns, e.name.as_str()), (Namespace::Html, "script" | "img") | (Namespace::Svg, "script")) => {}
                    _ => walk(doc, c, out),
                }
            }
        }
        let mut s = String::new();
        walk(self, o, &mut s);
        s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }
    pub fn option_value(&self, o: NodeId) -> String {
        self.attr(o, "value").map_or_else(|| self.option_text(o), str::to_string)
    }

    /// Whether a `<select>` shows its options as a list instead of a menu.
    pub fn is_list_box(&self, select: NodeId) -> bool {
        self.attr(select, "multiple").is_some()
            || self.attr(select, "size").and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|s| s > 1)
    }

    /// A bit of what is known about the look of an element.
    pub fn looks(&self, n: NodeId, bits: u8) -> bool {
        self.element(n).is_some_and(|e| e.look.get() & bits == bits)
    }
    pub fn set_look(&self, n: NodeId, bits: u8, on: bool) {
        if let Some(e) = self.element(n) {
            e.look.set(if on { e.look.get() | bits } else { e.look.get() & !bits });
            self.log(n);
        }
    }
    /// The button that a drop-down has instead of the usual one.
    pub fn picker_button(&self, select: NodeId) -> Option<NodeId> {
        self.children(select).iter().copied().find(|&c| self.element(c).is_some()).filter(|&c| self.is_html(c, "button"))
    }
    /// The element that stands for `::picker(select)`.
    pub fn picker(&self, select: NodeId) -> Option<NodeId> {
        self.children(self.element(select).filter(|e| e.is_html("select"))?.shadow?).last().copied()
    }
    /// The select that an element is the picker of.
    pub fn picker_of(&self, n: NodeId) -> Option<NodeId> {
        let host = self.shadow(self.parent(n)?)?.host;
        (self.picker(host) == Some(n)).then_some(host)
    }

    /// The `<selectedcontent>` elements that a select keeps up to date.
    pub fn mirrors(&self, select: NodeId) -> Vec<NodeId> {
        let up = |n: NodeId| std::iter::successors(self.parent(n), |&p| self.parent(p));
        let enabled = |&n: &NodeId| {
            let selects = up(n).filter(|&p| self.is_html(p, "select")).count();
            selects == 1 && !up(n).any(|p| self.is_html(p, "option") || self.is_html(p, "selectedcontent"))
        };
        self.descendants(select).filter(|&n| self.is_html(n, "selectedcontent")).filter(enabled).collect()
    }
    /// What they show copies of: what is in the chosen option, or all options.
    pub fn mirrored(&self, select: NodeId) -> Vec<NodeId> {
        if self.attr(select, "multiple").is_some() {
            return self.options(select);
        }
        self.chosen_options(select).first().map_or(Vec::new(), |&o| self.children(o).to_vec())
    }

    /// The option a drop-down `<select>` shows.
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        let (version, of, o) = self.chosen.get();
        if version == self.version && of == select {
            return o;
        }
        let o = self.find_selected(select);
        self.chosen.set((self.version, select, o));
        o
    }
    /// Whether a drop-down surely has an option that was chosen.
    pub fn has_checked(&self, select: NodeId) -> bool {
        let (_, of, o) = self.chosen.get();
        o.is_some_and(|o| of == select && self.is_checked(o) && self.parent(o).and_then(|p| self.select_around(p)) == Some(select))
    }
    fn find_selected(&self, select: NodeId) -> Option<NodeId> {
        let options = self.options(select);
        let chosen = options.iter().rev().copied().find(|&o| self.is_checked(o));
        if chosen.is_none() && self.element(select).is_some_and(|e| e.state.soft & BLANK != 0) {
            return None;
        }
        chosen.or_else(|| options.iter().copied().find(|&o| !self.option_disabled(o)))
    }

    pub fn is_html(&self, id: NodeId, name: &str) -> bool {
        self.element(id).is_some_and(|e| e.is_html(name))
    }

    /// Shows a popover (1), a modal dialog (2) or what fills the screen (3)
    /// above the page, or not.
    pub fn set_layer(&mut self, n: NodeId, layer: u8) {
        self.top_layer.retain(|&m| m != n);
        if layer != 0 {
            self.top_layer.push(n);
        }
        if let Some(e) = self.element_mut(n) {
            e.state.layer = layer;
        }
        if let Some(s) = self.picker_of(n) {
            self.set_look(s, PICKING, layer != 0);
        }
    }

    pub fn detach(&mut self, id: NodeId) {
        let Some(p) = self.nodes[id.0 as usize].parent else { return };
        self.disturbed |= id.0 < self.watched;
        for n in self.top_layer.clone() {
            let up = |&n: &NodeId| self.parent(n).or_else(|| self.shadow(n).map(|s| s.host));
            if std::iter::successors(Some(n), up).any(|a| a == id) {
                self.set_layer(n, 0);
            }
        }
        let i = self.index(id);
        self.nodes[id.0 as usize].parent = None;
        self.node_mut(p).children.remove(i);
        if !self.loose.is_empty() {
            let mut loose = std::mem::take(&mut self.loose);
            loose.retain(|&(c, f)| self.root(c) == self.root(f));
            self.loose = loose;
        }
    }

    /// The position of a node among its siblings.
    pub fn index(&self, id: NodeId) -> usize {
        let n = self.node(id);
        let Some(p) = n.parent else { return 0 };
        let list = &self.node(p).children;
        let near = n.place.get() as usize;
        // It has probably not moved far since the last time.
        for i in [near, near.wrapping_sub(1), near + 1] {
            if list.get(i) == Some(&id) {
                n.place.set(i as u32);
                return i;
            }
        }
        // Nodes get added at the end, and often leave soon.
        if list.last() == Some(&id) {
            n.place.set(list.len() as u32 - 1);
            return list.len() - 1;
        }
        for (i, &c) in list.iter().enumerate() {
            self.node(c).place.set(i as u32);
        }
        n.place.get() as usize
    }
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.children(self.parent(id)?).get(self.index(id) + 1).copied()
    }
    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let i = self.index(id).checked_sub(1)?;
        self.children(self.parent(id)?).get(i).copied()
    }

    /// The name that `<template for>` finds a `<?start?>` or `<?marker?>` by.
    fn mark_name(&self, id: NodeId) -> Option<String> {
        let NodeData::ProcessingInstruction { target, data } = &self.node(id).data else { return None };
        if !matches!(&**target, "start" | "marker") {
            return None;
        }
        pseudo_attributes(data)?.into_iter().find(|a| a.0 == "name").map(|a| a.1)
    }
    /// Has to be told about processing instructions that are new or changed.
    pub fn note_mark(&mut self, id: NodeId) {
        if let Some(name) = self.mark_name(id) {
            self.marks.entry(name).or_default().push(id);
        }
    }
    /// The first of these with a name in a tree, but for some.
    pub fn find_mark(&self, scope: NodeId, name: &str, but: &dyn Fn(NodeId) -> bool) -> Option<NodeId> {
        let all = self.marks.get(name)?.iter().copied();
        let all = all.filter(|&n| !but(n) && self.contains(scope, n) && self.mark_name(n).as_deref() == Some(name));
        all.reduce(|a, b| if a != b && self.precedes(b, a) { b } else { a })
    }

    /// The topmost ancestor, not leaving shadow trees.
    pub fn root(&self, mut id: NodeId) -> NodeId {
        while let Some(p) = self.parent(id) {
            id = p;
        }
        id
    }
    /// The dialog or full screen element that keeps all else in the page of
    /// a node from being used. Pages in frames have their own.
    pub fn blocker(&self, n: NodeId) -> Option<NodeId> {
        let page = |mut n: NodeId| loop {
            n = self.root(n);
            match self.shadow(n) {
                Some(s) => n = s.host,
                None => break n,
            }
        };
        let mut all = self.top_layer.iter().copied().filter(|&m| self.element(m).is_some_and(|e| e.state.layer >= 2)).peekable();
        all.peek()?;
        let here = page(n);
        all.filter(|&m| page(m) == here).last()
    }
    pub fn shadow(&self, id: NodeId) -> Option<&Shadow> {
        match &self.node(id).data {
            NodeData::Shadow(s) => Some(s),
            _ => None,
        }
    }
    /// The parent, or the host for a shadow root.
    pub fn composed_parent(&self, id: NodeId) -> Option<NodeId> {
        self.parent(id).or_else(|| self.shadow(id).map(|s| s.host))
    }
    /// The topmost ancestor, going from shadow trees to their hosts.
    pub fn composed_root(&self, mut id: NodeId) -> NodeId {
        while let Some(p) = self.composed_parent(id) {
            id = p;
        }
        id
    }
    /// Whether a node is in the tree of a document.
    pub fn is_connected(&self, id: NodeId) -> bool {
        matches!(self.node(self.composed_root(id)).data, NodeData::Document)
    }
    /// Whether `a` is `n` or one of its ancestors.
    pub fn contains(&self, a: NodeId, n: NodeId) -> bool {
        std::iter::successors(Some(n), |&n| self.parent(n)).any(|n| n == a)
    }
    /// Whether `a` comes before `b` in the same tree.
    pub fn precedes(&self, a: NodeId, b: NodeId) -> bool {
        let path = |n: NodeId| {
            let mut v: Vec<NodeId> = std::iter::successors(Some(n), |&n| self.parent(n)).collect();
            v.reverse();
            v
        };
        let (x, y) = (path(a), path(b));
        match x.iter().zip(&y).position(|(p, q)| p != q) {
            Some(i) => self.index(x[i]) < self.index(y[i]),
            None => x.len() < y.len(),
        }
    }

    pub fn attach_shadow(&mut self, shadow: Shadow) -> NodeId {
        let host = shadow.host;
        let root = self.create(NodeData::Shadow(Box::new(shadow)));
        if let Some(e) = self.element_mut(host) {
            e.shadow = Some(root);
        }
        self.has_shadow = true;
        root
    }

    /// Makes the tree for a view transition.
    pub fn make_overlay(&mut self, host: NodeId) -> NodeId {
        let root = self.create(NodeData::Shadow(Box::new(Shadow {
            host,
            open: false,
            delegates_focus: false,
            manual_slots: false,
            clonable: false,
            serializable: false,
            declared: false,
            no_registry: false,
            reference: None,
        })));
        self.has_shadow = true;
        root
    }
    /// The view transition of an element other than the document element.
    pub fn scope(&self, host: NodeId) -> Option<&Scope> {
        self.scopes.iter().find(|s| s.host == host)
    }
    /// Whether a shadow root is the tree of a view transition.
    pub fn is_overlay(&self, root: NodeId) -> bool {
        self.overlay == Some(root) || self.scopes.iter().any(|s| s.overlay == Some(root))
    }

    /// The slot that a child of a shadow host is shown in.
    pub fn assigned_slot(&self, n: NodeId) -> Option<NodeId> {
        let host = self.parent(n)?;
        self.element(host)?.shadow?;
        self.with_slots(host, |s| s.slots.get(&n).copied())
    }
    /// The nodes assigned to a slot, without its fallback content.
    pub fn slotted(&self, slot: NodeId) -> Vec<NodeId> {
        let Some(host) = self.shadow(self.root(slot)).map(|s| s.host) else { return Vec::new() };
        self.with_slots(host, |s| s.nodes.get(&slot).cloned().unwrap_or_default())
    }
    fn with_slots<T>(&self, host: NodeId, f: impl FnOnce(&Slots) -> T) -> T {
        let mut cache = self.slots.borrow_mut();
        if cache.version != self.slot_version {
            *cache = Slots { version: self.slot_version, ..Default::default() };
        }
        if cache.hosts.insert(host) {
            for (slot, l) in self.assign_slots(host) {
                cache.slots.extend(l.iter().map(|&n| (n, slot)));
                cache.nodes.insert(slot, l);
            }
        }
        f(&cache)
    }
    /// Something other than the tree has changed what is in slots.
    pub fn slots_changed(&mut self) {
        // It could be anywhere.
        let l = self.log.get_mut();
        l.start += l.nodes.len() as u64 + 1;
        l.nodes.clear();
        self.version += 1;
        self.slot_version += 1;
    }
    fn assign_slots(&self, host: NodeId) -> HashMap<NodeId, Vec<NodeId>> {
        let mut out: HashMap<NodeId, Vec<NodeId>> = HashMap::default();
        let Some(i) = self.element(host).and_then(|e| e.shadow) else { return out };
        let NodeData::Shadow(s) = &self.node(i).data else { return out };
        let slots: Vec<NodeId> = self.descendants(i).filter(|&n| self.is_html(n, "slot")).collect();
        if s.manual_slots {
            for &slot in &slots {
                if let Some(l) = self.manual_slots.get(&slot) {
                    out.insert(slot, l.iter().copied().filter(|&n| self.parent(n) == Some(s.host)).collect());
                }
            }
            return out;
        }
        if self.is_html(s.host, "select") {
            // The button, if it comes first, and what the picker shows.
            let button = self.picker_button(s.host);
            for &c in self.children(s.host) {
                if matches!(self.node(c).data, NodeData::Element(_) | NodeData::Text(_)) {
                    out.entry(slots[(Some(c) != button) as usize]).or_default().push(c);
                }
            }
            return out;
        }
        let mut names: HashMap<&str, NodeId> = HashMap::default();
        for &slot in &slots {
            names.entry(self.attr(slot, "name").unwrap_or("")).or_insert(slot);
        }
        for &c in self.children(s.host) {
            let name = match &self.node(c).data {
                NodeData::Element(e) => e.attr("slot").unwrap_or(""),
                NodeData::Text(_) => "",
                _ => continue,
            };
            if let Some(&slot) = names.get(name) {
                out.entry(slot).or_default().push(c);
            }
        }
        out
    }

    /// The children a node is displayed with: those of its shadow root, or
    /// what is assigned to a slot.
    pub fn flat_children(&self, id: NodeId) -> std::borrow::Cow<'_, [NodeId]> {
        if self.has_shadow {
            if let Some(e) = self.element(id) {
                if let Some(o) = self.scope(id).and_then(|s| s.overlay) {
                    let own = e.shadow.map_or_else(|| if e.is_html("slot") { self.slotted(id) } else { Vec::new() }, |s| self.children(s).to_vec());
                    let own = if own.is_empty() && e.shadow.is_none() { self.children(id).to_vec() } else { own };
                    return [&own[..], self.children(o)].concat().into();
                }
                if let Some(s) = e.shadow {
                    return self.children(s).into();
                }
                if e.is_html("slot") {
                    let assigned = self.slotted(id);
                    if !assigned.is_empty() {
                        return assigned.into();
                    }
                }
                if let Some(o) = self.overlay.filter(|&o| self.shadow(o).is_some_and(|s| s.host == id)) {
                    return [self.children(id), self.children(o)].concat().into();
                }
            }
        }
        self.children(id).into()
    }
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.parent(id)?;
        if self.has_shadow {
            if let Some(s) = self.shadow(p) {
                return Some(s.host);
            }
            if self.element(p).is_some_and(|e| e.shadow.is_some()) {
                return self.assigned_slot(id);
            }
        }
        Some(p)
    }

    /// Sorts nodes by where they are in what `root` shows, and drops others.
    pub fn sorted(&self, root: NodeId, all: impl Iterator<Item = NodeId>) -> Vec<NodeId> {
        let path = |n: NodeId| {
            let (mut path, mut at) = (Vec::new(), n);
            while at != root {
                let p = self.flat_parent(at)?;
                path.push(if self.has_shadow { self.flat_children(p).iter().position(|&c| c == at)? } else { self.index(at) });
                at = p;
            }
            path.reverse();
            Some((path, n))
        };
        let mut list: Vec<_> = all.filter_map(path).collect();
        list.sort_unstable();
        list.into_iter().map(|l| l.1).collect()
    }

    /// Everything that `root` shows, or would show.
    pub fn flat_descendants(&self, root: NodeId) -> Vec<NodeId> {
        if !self.has_shadow {
            return self.descendants(root).collect();
        }
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.flat_children(n).iter().rev());
        }
        out
    }

    /// Inserts `child` into `parent` before `before`, or at the end.
    /// A `before` that is not a child of `parent` is treated as the end.
    pub fn insert(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        self.detach(child);
        let at = self.insertion_index(parent, before);
        self.node_mut(parent).children.insert(at, child);
        self.node_mut(child).parent = Some(parent);
    }

    fn insertion_index(&self, parent: NodeId, before: Option<NodeId>) -> usize {
        // The reference child is nearly always close to the end while parsing.
        let list = self.children(parent);
        before.and_then(|b| list.iter().rposition(|&c| c == b)).unwrap_or(list.len())
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.insert(parent, child, None);
    }

    /// Moves every child of `from` to the end of `to`.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        let kids = std::mem::take(&mut self.node_mut(from).children);
        for &k in &kids {
            self.disturbed |= k.0 < self.watched;
            self.node_mut(k).parent = Some(to);
        }
        self.node_mut(to).children.extend(kids);
    }

    /// Deep-clones `id`. The clone is detached.
    pub fn clone_subtree(&mut self, id: NodeId) -> NodeId {
        let copy = self.clone_node(id);
        for c in self.children(id).to_vec() {
            let c = self.clone_subtree(c);
            self.append(copy, c);
        }
        copy
    }

    /// Copies a node with nothing in it.
    pub fn clone_empty(&mut self, id: NodeId) -> NodeId {
        let Some(t) = self.element(id).and_then(|e| e.template) else { return self.clone_node(id) };
        let empty = self.clone_node(t);
        self.keep_inert(Some(empty));
        let set = |d: &mut Document, t: NodeId| if let NodeData::Element(e) = &mut d.node_mut(id).data { e.template = Some(t) };
        set(self, empty);
        let copy = self.clone_node(id);
        set(self, t);
        copy
    }

    /// Copies a node without its children, except for a template's contents.
    pub fn clone_node(&mut self, id: NodeId) -> NodeId {
        let mut data = self.node(id).data.clone();
        if let NodeData::Element(e) = &mut data {
            e.template = e.template.map(|t| self.clone_subtree(t));
            self.keep_inert(e.template);
            e.state.selection = (0, 0, 0);
            e.state.layer = 0;
            e.state.edited = false;
            e.state.chosen = false;
            e.shadow = None;
            e.look = Cell::new(0);
            if e.wanted.take().is_some() {
                e.current_src = None;
                e.state.deferred = false;
            }
        }
        let n = self.create(data);
        if self.cdata.contains(&id) {
            self.cdata.insert(n);
        }
        n
    }

    /// Copies a node of another document, with all its descendants.
    pub fn import(&mut self, from: &Document, id: NodeId) -> NodeId {
        let copy = self.import_one(from, id);
        for &c in from.children(id) {
            let c = self.import(from, c);
            self.append(copy, c);
        }
        if let Some(s) = from.element(id).and_then(|e| e.shadow) {
            if let Some(info) = from.shadow(s) {
                let root = self.attach_shadow(Shadow { host: copy, ..info.clone() });
                for &c in from.children(s) {
                    let c = self.import(from, c);
                    self.append(root, c);
                }
            }
        }
        copy
    }
    /// Copies a node of another document without its children.
    pub fn import_one(&mut self, from: &Document, id: NodeId) -> NodeId {
        let mut data = from.node(id).data.clone();
        // Each document has its own numbers for namespaces.
        let mut here = |ns: &mut Namespace| {
            if let (Namespace::Other(_), Some(uri)) = (*ns, from.namespace_uri(*ns)) {
                *ns = self.namespace(uri);
            }
        };
        if let NodeData::Element(e) = &mut data {
            here(&mut e.ns);
            e.attrs.iter_mut().for_each(|a| here(&mut a.ns));
        }
        if let NodeData::Element(e) = &mut data {
            e.template = e.template.map(|t| self.import(from, t));
            self.keep_inert(e.template);
            e.shadow = None;
            e.look = Cell::new(0);
            if e.wanted.take().is_some() {
                e.current_src = None;
                e.state.deferred = false;
            }
        }
        let n = self.create(data);
        if from.cdata.contains(&id) {
            self.cdata.insert(n);
        }
        n
    }

    /// Inserts text, merging with an adjacent preceding text node.
    pub fn insert_text(&mut self, parent: NodeId, text: &str, before: Option<NodeId>) {
        let at = self.insertion_index(parent, before);
        if at > 0 {
            let prev = self.children(parent)[at - 1];
            if self.cdata.contains(&prev) {
                return self.new_text(parent, text, before);
            }
            let old = prev.0 < self.watched && self.grown.last().is_none_or(|g| g.0 != prev);
            if let NodeData::Text(t) = &mut self.node_mut(prev).data {
                let before = if old { Some(t.clone()) } else { None };
                t.push_str(text);
                self.grown.extend(before.map(|b| (prev, b)));
                return;
            }
        }
        self.new_text(parent, text, before);
    }
    fn new_text(&mut self, parent: NodeId, text: &str, before: Option<NodeId>) {
        let t = self.create(NodeData::Text(text.to_string()));
        self.insert(parent, t, before);
    }

    /// Pre-order traversal of `root` and its descendants.
    pub fn descendants(&self, root: NodeId) -> Descendants<'_> {
        Descendants { doc: self, stack: vec![root] }
    }

    /// The node after `n` in the tree of `root`.
    pub fn next_in(&self, n: NodeId, root: NodeId) -> Option<NodeId> {
        if let Some(&c) = self.children(n).first() {
            return Some(c);
        }
        let mut n = n;
        while n != root {
            if let Some(s) = self.next_sibling(n) {
                return Some(s);
            }
            n = self.parent(n)?;
        }
        None
    }

    pub fn find_html(&self, name: &str) -> Option<NodeId> {
        self.descendants(self.page).find(|&n| self.is_html(n, name))
    }

    /// The root element of the document.
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(self.page).iter().copied().find(|&c| self.element(c).is_some())
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        for n in self.descendants(id) {
            if let NodeData::Text(t) = &self.node(n).data {
                out.push_str(t);
            }
        }
        out
    }

    /// The document title, with ASCII whitespace stripped and collapsed.
    pub fn title(&self) -> String {
        let t = self.find_html("title").map(|t| self.text_content(t)).unwrap_or_default();
        t.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Serialises a node itself.
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_node(id, &mut out);
        out
    }

    /// Serialises the children of `id` (HTML fragment serialisation algorithm).
    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_children(id, &mut out);
        out
    }

    fn serialize_children(&self, id: NodeId, out: &mut String) {
        self.serialize_inside(id, None, out);
    }

    /// The markup in a node, with the shadow roots that `shows` picks.
    pub fn html_with_shadows(&self, id: NodeId, shows: &dyn Fn(NodeId, &Shadow) -> bool) -> String {
        let mut out = String::new();
        self.serialize_inside(id, Some(shows), &mut out);
        out
    }
    fn serialize_inside(&self, id: NodeId, shows: Option<Shows>, out: &mut String) {
        if let (Some(shows), Some(root)) = (shows, self.element(id).and_then(|e| e.shadow)) {
            if let Some(s) = self.shadow(root).filter(|s| shows(root, s)) {
                let _ = write!(out, "<template shadowrootmode=\"{}\"", if s.open { "open" } else { "closed" });
                let flags = [
                    (s.delegates_focus, "shadowrootdelegatesfocus=\"\""),
                    (s.serializable, "shadowrootserializable=\"\""),
                    (s.manual_slots, "shadowrootslotassignment=\"manual\""),
                    (s.clonable, "shadowrootclonable=\"\""),
                ];
                for (_, name) in flags.iter().filter(|f| f.0) {
                    let _ = write!(out, " {name}");
                }
                if let Some(id) = &s.reference {
                    out.push_str(" shadowrootreferencetarget=\"");
                    escape(id, true, out);
                    out.push('"');
                }
                if self.marked.contains(&root) {
                    out.push_str(" shadowrootcustomelementregistry=\"\"");
                }
                out.push('>');
                self.serialize_inside(root, Some(shows), out);
                out.push_str("</template>");
            }
        }
        let id = self.element(id).and_then(|e| e.template).unwrap_or(id);
        for &c in self.children(id) {
            self.serialize_part(c, shows, out);
        }
    }
    fn serialize_node(&self, id: NodeId, out: &mut String) {
        self.serialize_part(id, None, out);
    }
    fn serialize_part(&self, id: NodeId, shows: Option<Shows>, out: &mut String) {
        match &self.node(id).data {
            NodeData::Document | NodeData::Fragment | NodeData::Shadow(_) => self.serialize_children(id, out),
            NodeData::Doctype(d) => {
                let name = &d.name;
                let _ = write!(out, "<!DOCTYPE {name}>");
            }
            NodeData::Comment(c) => {
                let _ = write!(out, "<!--{c}-->");
            }
            NodeData::ProcessingInstruction { target, data } => {
                let _ = write!(out, "<?{target} {data}?>");
            }
            NodeData::Text(t) => {
                let raw = self.parent(id).and_then(|p| self.element(p)).is_some_and(|e| {
                    e.ns == Namespace::Html
                        && matches!(
                            e.name.as_str(),
                            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
                        )
                });
                if raw {
                    out.push_str(t);
                } else {
                    escape(t, false, out);
                }
            }
            NodeData::Element(e) => {
                out.push('<');
                if let Some(p) = &e.prefix {
                    let _ = write!(out, "{p}:");
                }
                out.push_str(&e.name);
                if let Some(is) = e.is.as_ref().filter(|_| e.attr("is").is_none()) {
                    out.push_str(" is=\"");
                    escape(is, true, out);
                    out.push('"');
                }
                for a in &e.attrs {
                    out.push(' ');
                    if let Some(p) = &a.prefix {
                        out.push_str(p);
                        out.push(':');
                    }
                    out.push_str(&a.name);
                    out.push_str("=\"");
                    escape(&a.value, true, out);
                    out.push('"');
                }
                out.push('>');
                if e.ns == Namespace::Html && is_void(&e.name) {
                    return;
                }
                self.serialize_inside(id, shows, out);
                let _ = write!(out, "</{}>", e.qualified());
            }
        }
    }
}

/// Whether an element is a button that asks for a permission. What it shows
/// is up to the browser, and pages can change little about it.
pub fn is_asker(e: &Element) -> bool {
    e.is_html("camera") || e.is_html("microphone") || e.is_html("usermedia") || e.is_html("geolocation") || e.is_html("install")
}

/// Whether an element is left out where a `<selectedcontent>` copies options.
pub fn is_omitted(e: &Element) -> bool {
    match e.ns {
        Namespace::Html => matches!(e.name.as_str(), "script" | "frame" | "iframe" | "embed" | "object"),
        Namespace::Svg => e.name == "script",
        _ => false,
    }
}

/// Whether an element may have a shadow root.
/// Whether the text of an element says nothing about that around it.
fn has_own_direction(e: &Element) -> bool {
    e.attr("dir").is_some_and(|d| ["ltr", "rtl", "auto"].iter().any(|k| d.eq_ignore_ascii_case(k)))
        || e.ns == Namespace::Html && matches!(e.name.as_str(), "bdi" | "script" | "style" | "textarea" | "input")
}

pub fn can_host_shadow(e: &Element) -> bool {
    e.ns == Namespace::Html
        && (e.name.contains('-')
            || matches!(
                e.name.as_str(),
                "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    | "header" | "main" | "nav" | "p" | "section" | "span"
            ))
}

pub fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area" | "base" | "basefont" | "bgsound" | "br" | "col" | "embed" | "frame" | "hr" | "img" | "input"
            | "keygen" | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

pub struct Descendants<'a> {
    doc: &'a Document,
    stack: Vec<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.stack.pop()?;
        self.stack.extend(self.doc.children(id).iter().rev());
        Some(id)
    }
}

/// Whether the first letter in a text with a direction goes from right to
/// left.
fn first_strong(s: &str) -> Option<bool> {
    let right = |c: char| {
        matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
    };
    s.chars().find_map(|c| match c {
        '\u{200e}' => Some(false),
        '\u{200f}' | '\u{61c}' => Some(true),
        c if c.is_alphabetic() => Some(right(c)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_detach_and_text_merge() {
        let mut d = Document::new();
        let a = d.create_element(Namespace::Html, "div", vec![]);
        let b = d.create_element(Namespace::Html, "b", vec![Attribute::new("title", "a\"<b")]);
        d.append(Document::ROOT, a);
        d.append(a, b);
        d.insert_text(a, "x", Some(b));
        d.insert_text(a, "y", Some(b));
        d.insert_text(a, "z & <", None);
        assert_eq!(d.inner_html(Document::ROOT), "<div>xy<b title=\"a&quot;&lt;b\"></b>z &amp; &lt;</div>");
        d.detach(b);
        assert_eq!(d.parent(b), None);
        assert_eq!(d.children(a).len(), 2);
    }
}

/// Whether XML can have a character (XML 1.0 §2.2).
fn is_xml_char(c: char) -> bool {
    c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}') || matches!(c, '\t' | '\n' | '\r')
}
/// Whether a text is a name in XML (§2.3).
pub fn is_xml_name(s: &str) -> bool {
    let starts = |c: char| {
        matches!(c, ':' | '_' | 'A'..='Z' | 'a'..='z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}'
            | '\u{37f}'..='\u{1fff}' | '\u{200c}' | '\u{200d}' | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
            | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
    };
    let goes_on = |c: char| starts(c) || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}' | '\u{2040}');
    s.chars().next().is_some_and(starts) && s.chars().all(goes_on)
}

/// The attributes in the data of a processing instruction, written as in XML.
/// None if anything else is in it.
pub fn pseudo_attributes(data: &str) -> Option<Vec<(String, String)>> {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
    let mut out: Vec<(String, String)> = Vec::new();
    if !data.chars().all(is_xml_char) {
        return None;
    }
    let mut rest = data.trim_start_matches(is_space);
    while !rest.is_empty() {
        let (name, after) = rest.split_once('=')?;
        let name = name.trim_end_matches(is_space);
        if !is_xml_name(name) || out.iter().any(|a| a.0 == name) {
            return None;
        }
        let after = after.trim_start_matches(is_space);
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        out.push((name.into(), unescaped(value)?));
        rest = next.trim_start_matches(is_space);
        if rest.len() == next.len() && !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}
fn unescaped(v: &str) -> Option<String> {
    if v.contains('<') {
        return None;
    }
    let mut parts = v.split('&');
    let mut out = parts.next()?.to_string();
    for p in parts {
        let (name, rest) = p.split_once(';')?;
        let c = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let n = name.strip_prefix('#')?;
                let (digits, base) = n.strip_prefix('x').map_or((n, 10), |h| (h, 16));
                if digits.starts_with('+') {
                    return None;
                }
                char::from_u32(u32::from_str_radix(digits, base).ok()?).filter(|c| is_xml_char(*c))?
            }
        };
        out.push(c);
        out.push_str(rest);
    }
    Some(out)
}
