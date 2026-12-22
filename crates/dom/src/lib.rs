//! Arena-backed DOM tree (WHATWG DOM Standard, node tree subset).
//!
//! Nodes are addressed by [`NodeId`] and never freed while the document lives,
//! so ids stay valid after a node has been detached.

use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Namespace {
    Html,
    MathMl,
    Svg,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attribute {
    /// Namespace prefix (`xlink`, `xml`, `xmlns`) for adjusted foreign attributes.
    pub prefix: Option<&'static str>,
    pub name: String,
    pub value: String,
}

impl Attribute {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { prefix: None, name: name.into(), value: value.into() }
    }
}

#[derive(Clone, Debug)]
pub struct Element {
    pub ns: Namespace,
    pub name: String,
    pub attrs: Vec<Attribute>,
    /// The template contents fragment, for HTML `template` elements.
    pub template: Option<NodeId>,
    /// The image source chosen from `srcset` or `<picture>`, as in
    /// `HTMLImageElement.currentSrc`.
    pub current_src: Option<String>,
    pub state: ControlState,
}

/// The state of a form control where it differs from its attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlState {
    /// Set once the value has been edited ("dirty value flag").
    pub value: Option<String>,
    /// Set once checkedness or selectedness has been changed.
    pub checked: Option<bool>,
    pub indeterminate: bool,
}

impl Element {
    /// Checkedness of an input, or selectedness of an option.
    pub fn is_checked(&self) -> bool {
        self.state.checked.unwrap_or_else(|| {
            self.attr(if self.name == "option" { "selected" } else { "checked" }).is_some()
        })
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.prefix.is_none() && a.name == name).map(|a| a.value.as_str())
    }
    pub fn is_html(&self, name: &str) -> bool {
        self.ns == Namespace::Html && self.name == name
    }
}

#[derive(Clone, Debug)]
pub enum NodeData {
    Document,
    Fragment,
    Doctype { name: String, public_id: String, system_id: String },
    Element(Element),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
}

#[derive(Clone, Debug)]
pub struct Node {
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub data: NodeData,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum QuirksMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

#[derive(Clone, Debug)]
pub struct Document {
    nodes: Vec<Node>,
    pub quirks: QuirksMode,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub const ROOT: NodeId = NodeId(0);

    pub fn new() -> Self {
        let root = Node { parent: None, children: Vec::new(), data: NodeData::Document };
        Self { nodes: vec![root], quirks: QuirksMode::NoQuirks }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn create(&mut self, data: NodeData) -> NodeId {
        self.nodes.push(Node { parent: None, children: Vec::new(), data });
        NodeId(self.nodes.len() as u32 - 1)
    }

    pub fn create_element(&mut self, ns: Namespace, name: &str, attrs: Vec<Attribute>) -> NodeId {
        let template = (ns == Namespace::Html && name == "template").then(|| self.create(NodeData::Fragment));
        self.create(NodeData::Element(Element { ns, name: name.to_string(), attrs, template, current_src: None, state: ControlState::default() }))
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }
    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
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

    pub fn is_checked(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(Element::is_checked)
    }

    /// The options of a `<select>`, in order.
    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.descendants(select).filter(|&o| self.is_html(o, "option")).collect()
    }

    /// Whether a `<select>` shows its options as a list instead of a menu.
    pub fn is_list_box(&self, select: NodeId) -> bool {
        self.attr(select, "multiple").is_some()
            || self.attr(select, "size").and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|s| s > 1)
    }

    /// The option a drop-down `<select>` shows.
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        let options = self.options(select);
        let chosen = options.iter().rev().copied().find(|&o| self.is_checked(o));
        chosen.or_else(|| options.iter().copied().find(|&o| self.attr(o, "disabled").is_none()))
    }

    pub fn is_html(&self, id: NodeId, name: &str) -> bool {
        self.element(id).is_some_and(|e| e.is_html(name))
    }

    pub fn detach(&mut self, id: NodeId) {
        if let Some(p) = self.nodes[id.0 as usize].parent.take() {
            self.node_mut(p).children.retain(|&c| c != id);
        }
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
            self.node_mut(k).parent = Some(to);
        }
        self.node_mut(to).children.extend(kids);
    }

    /// Deep-clones `id`. The clone is detached.
    pub fn clone_subtree(&mut self, id: NodeId) -> NodeId {
        let mut data = self.node(id).data.clone();
        if let NodeData::Element(e) = &mut data {
            e.template = e.template.map(|t| self.clone_subtree(t));
        }
        let copy = self.create(data);
        for c in self.children(id).to_vec() {
            let c = self.clone_subtree(c);
            self.append(copy, c);
        }
        copy
    }

    /// Inserts text, merging with an adjacent preceding text node.
    pub fn insert_text(&mut self, parent: NodeId, text: &str, before: Option<NodeId>) {
        let at = self.insertion_index(parent, before);
        if at > 0 {
            let prev = self.children(parent)[at - 1];
            if let NodeData::Text(t) = &mut self.node_mut(prev).data {
                t.push_str(text);
                return;
            }
        }
        let t = self.create(NodeData::Text(text.to_string()));
        self.insert(parent, t, before);
    }

    /// Pre-order traversal of `root` and its descendants.
    pub fn descendants(&self, root: NodeId) -> Descendants<'_> {
        Descendants { doc: self, stack: vec![root] }
    }

    pub fn find_html(&self, name: &str) -> Option<NodeId> {
        self.descendants(Self::ROOT).find(|&n| self.is_html(n, name))
    }

    /// The root element of the document.
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(Self::ROOT).iter().copied().find(|&c| self.element(c).is_some())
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

    /// Serialises the children of `id` (HTML fragment serialisation algorithm).
    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_children(id, &mut out);
        out
    }

    fn serialize_children(&self, id: NodeId, out: &mut String) {
        let id = self.element(id).and_then(|e| e.template).unwrap_or(id);
        for &c in self.children(id) {
            self.serialize_node(c, out);
        }
    }

    fn serialize_node(&self, id: NodeId, out: &mut String) {
        match &self.node(id).data {
            NodeData::Document | NodeData::Fragment => self.serialize_children(id, out),
            NodeData::Doctype { name, .. } => {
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
                out.push_str(&e.name);
                for a in &e.attrs {
                    out.push(' ');
                    if let Some(p) = a.prefix {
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
                self.serialize_children(id, out);
                let _ = write!(out, "</{}>", e.name);
            }
        }
    }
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
