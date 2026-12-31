//! Nodes, elements and documents (DOM Standard §4, DOM Parsing).

use super::classes as c;
use super::collection::*;
use super::*;
use rustium_html::sieve::Sieve;
use rustium_url::Url;
use rustium_dom::{can_host_shadow, Attribute, Shadow};

type Args<'a> = &'a [Value];

pub(crate) fn doc_of(core: &Core, n: NodeId) -> NodeId {
    let root = core.doc.composed_root(n);
    match core.doc.node(root).data {
        NodeData::Document => root,
        _ => {
            let inert = core.doc.inert_document.filter(|_| core.doc.inert.contains(&root));
            inert.or_else(|| core.owners.get(&root).copied()).unwrap_or(Document::ROOT)
        }
    }
}

pub(super) fn is_html_doc(core: &Core, n: NodeId) -> bool {
    !core.is_xml(doc_of(core, n))
}

fn node_type(core: &Core, n: NodeId) -> u8 {
    match core.doc.node(n).data {
        NodeData::Element(_) => 1,
        NodeData::Text(_) if core.doc.cdata.contains(&n) => 4,
        NodeData::Text(_) => 3,
        NodeData::ProcessingInstruction { .. } => 7,
        NodeData::Comment(_) => 8,
        NodeData::Document => 9,
        NodeData::Doctype(_) => 10,
        NodeData::Fragment | NodeData::Shadow(_) => 11,
    }
}

fn node_name(core: &Core, n: NodeId) -> String {
    match &core.doc.node(n).data {
        NodeData::Element(e) => tag_name(core, n, e),
        NodeData::Text(_) if core.doc.cdata.contains(&n) => "#cdata-section".into(),
        NodeData::Text(_) => "#text".into(),
        NodeData::ProcessingInstruction { target, .. } => target.to_string(),
        NodeData::Comment(_) => "#comment".into(),
        NodeData::Document => "#document".into(),
        NodeData::Doctype(d) => d.name.clone(),
        NodeData::Fragment | NodeData::Shadow(_) => "#document-fragment".into(),
    }
}
fn tag_name(core: &Core, n: NodeId, e: &rustium_dom::Element) -> String {
    let q = e.qualified();
    if e.ns == Namespace::Html && is_html_doc(core, n) { q.to_ascii_uppercase() } else { q }
}

/// The text of a character data node.
pub(super) fn char_data(core: &Core, n: NodeId) -> Option<&str> {
    match &core.doc.node(n).data {
        NodeData::Text(t) | NodeData::Comment(t) | NodeData::ProcessingInstruction { data: t, .. } => Some(t),
        _ => None,
    }
}

fn text_content(core: &Core, n: NodeId) -> Option<String> {
    match &core.doc.node(n).data {
        NodeData::Document | NodeData::Doctype(_) => None,
        NodeData::Element(_) | NodeData::Fragment | NodeData::Shadow(_) => Some(core.doc.text_content(n)),
        _ => char_data(core, n).map(str::to_string),
    }
}

/// Replaces all children with one text node.
pub(crate) fn set_text(core: &mut Core, n: NodeId, text: &str) {
    if text.is_empty() {
        return core.clear(n);
    }
    let t = core.doc.create(NodeData::Text(text.to_string()));
    core.replace_all(n, t);
}

fn set_node_value(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let v = text_or_empty(vm, args, 0)?;
    if char_data(core(vm), n).is_some() {
        replace_data(core(vm), n, 0, u32::MAX, &v);
        settle(vm);
    }
    Ok(Value::Undefined)
}
pub(super) fn get_text_content(vm: &mut Vm, this: Value, _: Args) -> Res {
    let n = node(vm, this)?;
    let s = text_content(core(vm), n);
    nullable_string(vm, s)
}
fn set_text_content(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let v = if arg(args, 0).is_nullish() { String::new() } else { text(vm, args, 0)? };
    match core(vm).doc.node(n).data {
        NodeData::Element(_) | NodeData::Fragment | NodeData::Shadow(_) => set_text(core(vm), n, &v),
        NodeData::Document | NodeData::Doctype(_) => {}
        _ => replace_data(core(vm), n, 0, u32::MAX, &v),
    }
    settle(vm);
    Ok(Value::Undefined)
}

// ---- insertion ---------------------------------------------------------

/// Whether a tree has a template with these contents in it, or in the contents
/// of one of its templates.
fn has_contents(doc: &Document, tree: NodeId, contents: NodeId) -> bool {
    doc.descendants(tree).filter_map(|n| doc.element(n)?.template).any(|t| t == contents || has_contents(doc, t, contents))
}

/// Whether `node` may go into `parent` before `child` (§4.2.3).
pub(super) fn check_insertion(vm: &mut Vm, parent: NodeId, node: NodeId, child: Option<NodeId>, replaced: Option<NodeId>) -> Res<()> {
    may_insert(vm, parent, node, child, replaced)?;
    let doc = &core(vm).doc;
    let framed = matches!(doc.node(parent).data, NodeData::Document)
        && doc.parent(node).is_some_and(|p| p != parent)
        && doc.descendants(node).any(|n| doc.is_html(n, "iframe") || doc.is_html(n, "frame"));
    if framed {
        // Its frames unload as it leaves its old place, which may change the
        // new one.
        core(vm).remove(node);
        settle(vm);
        return may_insert(vm, parent, node, child, replaced);
    }
    // The page that it leaves has to notice.
    if core(vm).doc.has_shadow && core(vm).doc.parent(node).is_some() {
        if let Some(r) = super::frames::realm_of_node(vm, node).filter(|&r| r != vm.realm) {
            super::frames::within(vm, r, |vm| core(vm).remove(node));
        }
    }
    Ok(())
}
fn may_insert(vm: &mut Vm, parent: NodeId, node: NodeId, child: Option<NodeId>, replaced: Option<NodeId>) -> Res<()> {
    let core = core(vm);
    let doc = &core.doc;
    let hierarchy = |vm: &mut Vm, m: &str| Err(failed(vm, "HierarchyRequestError", m));
    if !matches!(
        doc.node(parent).data,
        NodeData::Document | NodeData::Fragment | NodeData::Shadow(_) | NodeData::Element(_)
    ) {
        return hierarchy(vm, "This node type does not support this method.");
    }
    // Templates contain their contents.
    let mut up = Some(parent);
    while let Some(p) = up {
        if p == node {
            return hierarchy(vm, "The new child element contains the parent.");
        }
        up = doc.composed_parent(p);
    }
    let root = doc.composed_root(parent);
    if matches!(doc.node(root).data, NodeData::Fragment) && has_contents(doc, node, root) {
        return hierarchy(vm, "The new child element contains the parent.");
    }
    if let Some(ch) = child.or(replaced) {
        if doc.parent(ch) != Some(parent) {
            let m = if replaced.is_some() {
                "The node to be replaced is not a child of this node."
            } else {
                "The node before which the new node is to be inserted is not a child of this node."
            };
            return Err(failed(vm, "NotFoundError", m));
        }
    }
    let kind = node_type(core, node);
    let in_document = matches!(core.doc.node(parent).data, NodeData::Document);
    if kind == 9 {
        return hierarchy(vm, "Nodes of type '#document' may not be inserted inside nodes of this type.");
    }
    if (matches!(kind, 3 | 4) && in_document) || (kind == 10 && !in_document) {
        let m = format!("Nodes of type '{}' may not be inserted inside nodes of type '{}'.", node_name(core, node), node_name(core, parent));
        return hierarchy(vm, &m);
    }
    if !in_document {
        return Ok(());
    }
    // A document has one element, after its doctype.
    let doc = &core.doc;
    let new: Vec<NodeId> = if kind == 11 { doc.children(node).to_vec() } else { vec![node] };
    let elements = new.iter().filter(|&&n| doc.element(n).is_some()).count();
    if new.iter().any(|&n| node_type(core, n) == 3) {
        return hierarchy(vm, "Nodes of type '#text' may not be inserted inside nodes of type '#document'.");
    }
    let others: Vec<NodeId> = doc.children(parent).iter().copied().filter(|&n| Some(n) != replaced).collect();
    if elements > 0 {
        let has = others.iter().any(|&n| doc.element(n).is_some());
        let at = child.or(replaced).map(|c| doc.index(c));
        let doctype_after = at.is_some_and(|at| others.iter().any(|&n| node_type(core, n) == 10 && doc.index(n) > at || Some(n) == child && node_type(core, n) == 10));
        if elements > 1 || has || doctype_after {
            return hierarchy(vm, "Only one element on document allowed.");
        }
    }
    if kind == 10 {
        let has = others.iter().any(|&n| node_type(core, n) == 10);
        let at = child.or(replaced).map_or(usize::MAX, |c| doc.index(c));
        if has || others.iter().any(|&n| doc.element(n).is_some() && doc.index(n) < at) {
            return hierarchy(vm, "Only one doctype on document allowed.");
        }
    }
    Ok(())
}

fn insert_before(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let new = child_arg(vm, args)?;
    let before = optional_node(vm, args, 1)?;
    check_insertion(vm, parent, new, before, None)?;
    core(vm).insert(parent, new, before);
    settle(vm);
    Ok(args[0])
}
/// A node to insert. Attributes are nodes too, but nothing's children.
fn child_arg(vm: &mut Vm, args: Args) -> Res<NodeId> {
    if super::collection::attr_of(vm, arg(args, 0)).is_some() {
        return Err(failed(vm, "HierarchyRequestError", "Nodes of type '#attr' may not be inserted inside nodes of other types."));
    }
    node_arg(vm, args, 0)
}
fn append_child(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let new = child_arg(vm, args)?;
    check_insertion(vm, parent, new, None, None)?;
    core(vm).insert(parent, new, None);
    settle(vm);
    Ok(args[0])
}
fn replace_child(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let (new, old) = (child_arg(vm, args)?, node_arg(vm, args, 1)?);
    check_insertion(vm, parent, new, None, Some(old))?;
    core(vm).replace(parent, new, old);
    settle(vm);
    Ok(args[1])
}
fn remove_child(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let old = node_arg(vm, args, 0)?;
    if core(vm).doc.parent(old) != Some(parent) {
        return Err(failed(vm, "NotFoundError", "The node to be removed is not a child of this node."));
    }
    core(vm).remove(old);
    settle(vm);
    Ok(args[0])
}

/// Turns the arguments of `append()` and its like into one node.
fn node_from(vm: &mut Vm, args: Args) -> Res<Option<NodeId>> {
    let mut nodes = Vec::new();
    for &v in args {
        match as_node(vm, v) {
            Some(n) => nodes.push(n),
            None => {
                let s = vm.to_text(v)?;
                nodes.push(core(vm).doc.create(NodeData::Text(s)));
            }
        }
    }
    if let [n] = nodes[..] {
        return Ok(Some(n));
    }
    let core = core(vm);
    let f = core.doc.create(NodeData::Fragment);
    for n in nodes {
        core.insert(f, n, None);
    }
    Ok(Some(f))
}
fn append(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let Some(new) = node_from(vm, args)? else { return Ok(Value::Undefined) };
    check_insertion(vm, parent, new, None, None)?;
    core(vm).insert(parent, new, None);
    settle(vm);
    Ok(Value::Undefined)
}
fn prepend(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let Some(new) = node_from(vm, args)? else { return Ok(Value::Undefined) };
    let first = core(vm).doc.children(parent).first().copied();
    check_insertion(vm, parent, new, first, None)?;
    core(vm).insert(parent, new, first);
    settle(vm);
    Ok(Value::Undefined)
}
fn replace_children(vm: &mut Vm, this: Value, args: Args) -> Res {
    let parent = node(vm, this)?;
    let Some(new) = node_from(vm, args)? else { return Ok(Value::Undefined) };
    if core(vm).doc.element(parent).is_none() || core(vm).doc.contains(new, parent) {
        check_insertion(vm, parent, new, None, None)?;
    }
    core(vm).replace_all(parent, new);
    settle(vm);
    Ok(Value::Undefined)
}

/// `before()`, `after()` and `replaceWith()`.
fn beside(vm: &mut Vm, this: Value, args: Args, after: bool, replace: bool) -> Res {
    let n = node(vm, this)?;
    let Some(parent) = core(vm).doc.parent(n) else { return Ok(Value::Undefined) };
    let given: Vec<NodeId> = args.iter().filter_map(|&a| as_node(vm, a)).collect();
    let doc = &core(vm).doc;
    // The nearest sibling that is not an argument itself.
    let next = std::iter::successors(doc.next_sibling(n), |&s| doc.next_sibling(s)).find(|s| !given.contains(s));
    let prev = std::iter::successors(doc.prev_sibling(n), |&s| doc.prev_sibling(s)).find(|s| !given.contains(s));
    let Some(new) = node_from(vm, args)? else { return Ok(Value::Undefined) };
    let before = if after || replace {
        next
    } else {
        match prev {
            Some(p) => core(vm).doc.next_sibling(p),
            None => core(vm).doc.children(parent).first().copied(),
        }
    };
    check_insertion(vm, parent, new, before, None)?;
    if replace && core(vm).doc.parent(n) == Some(parent) {
        core(vm).replace(parent, new, n);
    } else {
        core(vm).insert(parent, new, before);
    }
    settle(vm);
    Ok(Value::Undefined)
}

// ---- parsing -----------------------------------------------------------

/// Parses HTML for a context element. The nodes are not in any tree yet.
fn parse_nodes(vm: &mut Vm, context: NodeId, html: &str, scripts_run: bool, shadow_roots: bool, sieve: Option<&Rc<Sieve>>) -> Vec<NodeId> {
    let core = core(vm);
    let place = core.doc.element(context).and_then(|e| e.template).unwrap_or(context);
    // Shadow roots are parsed as their hosts, and the contents of templates as
    // those.
    let context = super::markup::context_of(core, context).unwrap_or(context);
    let in_form = std::iter::successors(Some(context), |&n| core.doc.parent(n)).any(|n| core.doc.is_html(n, "form"));
    let (ns, name, attrs) = match core.doc.element(context) {
        Some(e) => (e.ns, e.name.clone(), e.attrs.clone()),
        _ => (Namespace::Html, "body".to_string(), Vec::new()),
    };
    let quirks = core.doc.quirks;
    let owner = doc_of(core, place);
    let in_quirks = if owner == core.doc.page { core.quirks() } else { core.documents.get(&owner).is_some_and(|i| i.quirks) };
    let mut p = rustium_html::TreeBuilder::new(html, &rustium_html::Options { scripting: core.scripting && owner == core.doc.page, shadow_roots });
    p.sieve = sieve.cloned();
    p.in_form = in_form;
    if in_quirks {
        p.quirks = rustium_dom::QuirksMode::Quirks;
    }
    let (parsed, root) = p.parse_fragment(ns, &name, attrs);
    core.doc.quirks = quirks;
    let nodes: Vec<NodeId> = parsed.children(root).iter().map(|&n| core.doc.import(&parsed, n)).collect();
    nodes.iter().for_each(|&n| own(core, n, owner));
    core.home_fragment(place, &nodes, html);
    custom::upgrade_new(core, &nodes);
    if parsed.unclosed.is_some() {
        // It never runs.
        let last = nodes.last().and_then(|&n| core.doc.descendants(n).filter(|&n| core.doc.element(n).is_some_and(|e| e.name == "script")).last());
        core.started.extend(last);
    }
    if !scripts_run {
        nodes.iter().for_each(|&n| keep_from_running(core, n));
    }
    // Those outside of the page can have events as well.
    if core.scripting && owner == core.doc.page && html.contains("on") && !core.in_page(place) {
        for n in nodes.iter().flat_map(|&n| core.doc.descendants(n)).collect::<Vec<_>>() {
            let Some(e) = core.doc.element(n) else { continue };
            for a in e.attrs.iter().filter(|a| a.ns == Namespace::Null && a.name.starts_with("on")) {
                core.after.push_back(After::Handler(n, a.name.clone()));
            }
        }
    }
    nodes
}
/// The same, in a fragment.
pub(super) fn parse_sieved(vm: &mut Vm, context: NodeId, html: &str, scripts_run: bool, shadow_roots: bool, sieve: Option<&Rc<Sieve>>) -> NodeId {
    let nodes = parse_nodes(vm, context, html, scripts_run, shadow_roots, sieve);
    gather(vm, context, nodes)
}
/// Puts nodes that have been parsed for a place into a fragment.
fn gather(vm: &mut Vm, context: NodeId, nodes: Vec<NodeId>) -> NodeId {
    let doc = &mut core(vm).doc;
    let f = doc.create(NodeData::Fragment);
    for n in nodes {
        doc.append(f, n);
    }
    let owner = doc_of(core(vm), context);
    own(core(vm), f, owner);
    if crate::policy::trusted_state(&core(vm).rules.csp) > 0 {
        let doc = &core(vm).doc;
        let scripts: Vec<_> = doc.descendants(f).filter(|&n| doc.element(n).is_some_and(|e| e.name == "script")).collect();
        scripts.into_iter().for_each(|n| core(vm).trust_text(n));
    }
    f
}

/// Leaves only the children of `html`, `head` and `body` in a fragment.
pub(super) fn strip_outer(core: &mut Core, f: NodeId) {
    let is_outer = |core: &Core, n: NodeId| ["html", "head", "body"].iter().any(|t| core.doc.is_html(n, t));
    while let Some(n) = core.doc.children(f).iter().copied().find(|&n| is_outer(core, n)) {
        for c in core.doc.children(n).to_vec() {
            core.doc.detach(c);
            core.doc.insert(f, c, Some(n));
        }
        core.doc.detach(n);
    }
}
/// What a page gives to be parsed.
pub(super) enum Markup {
    Html(String, Option<Rc<Sieve>>, bool),
    /// Whether scripts in it run comes last in both.
    Xml(String, bool),
}
/// Reads markup for a place in the document of a node.
pub(super) fn markup_arg(vm: &mut Vm, near: NodeId, v: Value, sink: &str, runs: bool) -> Res<Markup> {
    if is_html_doc(core(vm), near) {
        let (html, sieve, runs) = trusted_markup(vm, v, sink, runs)?;
        return Ok(Markup::Html(html, sieve, runs));
    }
    Ok(Markup::Xml(trusted(vm, v, "TrustedHTML", sink)?, runs))
}
/// Parses markup for a parent, the way older methods do.
pub(super) fn legacy_fragment(vm: &mut Vm, context: NodeId, m: &Markup) -> Res<NodeId> {
    let (xml, runs) = match m {
        Markup::Html(html, sieve, runs) => return Ok(parse_sieved(vm, context, html, *runs, false, sieve.as_ref())),
        Markup::Xml(xml, runs) => (xml, *runs),
    };
    let core_ = core(vm);
    let element = super::markup::context_of(core_, context).unwrap_or(context);
    let doc = &core_.doc;
    let mut scope = HashMap::default();
    for e in std::iter::successors(Some(element), |&n| doc.parent(n)).filter_map(|n| doc.element(n)) {
        // The namespace of an element without one gives way to a declaration.
        let own = (e.prefix.as_deref().unwrap_or("").to_string(), doc.namespace_uri(e.ns).unwrap_or("").to_string());
        let declared = e.attrs.iter().filter(|a| a.ns == Namespace::Xmlns).map(|a| (if a.prefix.is_some() { a.name.clone() } else { String::new() }, a.value.clone()));
        let (first, last) = if own.1.is_empty() { (None, Some(own)) } else { (Some(own), None) };
        first.into_iter().chain(declared).chain(last).for_each(|(p, u)| {
            scope.entry(p).or_insert(u);
        });
    }
    let (parsed, root) = match rustium_html::xml::parse_fragment(xml, scope) {
        Ok(r) => r,
        Err(e) => return Err(failed(vm, "SyntaxError", &format!("The provided markup is invalid XML, and therefore cannot be inserted into an XML document: {e}"))),
    };
    let nodes: Vec<NodeId> = parsed.children(root).iter().map(|&n| core_.doc.import(&parsed, n)).collect();
    let owner = doc_of(core_, context);
    nodes.iter().for_each(|&n| own(core_, n, owner));
    custom::upgrade_new(core_, &nodes);
    if !runs {
        nodes.iter().for_each(|&n| keep_from_running(core_, n));
    }
    Ok(gather(vm, context, nodes))
}

fn get_inner(vm: &mut Vm, this: Value, _: Args) -> Res {
    let n = node(vm, this)?;
    let core = core(vm);
    let s = if is_html_doc(core, n) { core.doc.inner_html(n) } else { inner_xml(core, n) };
    string(vm, s)
}
/// `getHTML()`, which can show shadow roots too.
fn get_html(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let o = arg(args, 0);
    let all = flag(vm, o, "serializableShadowRoots")?;
    let list = member(vm, o, "shadowRoots")?;
    let mut roots = Vec::new();
    if !list.is_undefined() {
        for v in vm.array_like(list)? {
            roots.push(node(vm, v)?);
        }
    }
    let core = core(vm);
    custom::mark_homes(core);
    let s = if is_html_doc(core, n) {
        core.doc.html_with_shadows(n, &|n, s| all && s.serializable || roots.contains(&n))
    } else {
        inner_xml(core, n)
    };
    string(vm, s)
}
pub(super) fn inner_xml(core: &Core, n: NodeId) -> String {
    core.doc.children(n).iter().map(|&n| core.doc.outer_xml(n)).collect()
}
fn set_inner(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let v = if matches!(arg(args, 0), Value::Null) { vm.new_str("") } else { arg(args, 0) };
    let on = if core(vm).doc.element(n).is_some() { "Element innerHTML" } else { "ShadowRoot innerHTML" };
    let m = markup_arg(vm, n, v, on, false)?;
    set_html(vm, n, m)
}
fn set_html(vm: &mut Vm, n: NodeId, m: Markup) -> Res {
    // Without markup there is nothing to parse.
    let target = core(vm).doc.element(n).and_then(|e| e.template).unwrap_or(n);
    if let Markup::Html(html, None, _) = &m {
        if !html.contains(['<', '&', '\r', '\0']) && core(vm).doc.element(n).is_some_and(|e| plain_context(&e.name)) {
            set_text(core(vm), target, html);
            settle(vm);
            return Ok(Value::Undefined);
        }
    }
    let f = legacy_fragment(vm, target, &m)?;
    core(vm).replace_all(target, f);
    settle(vm);
    Ok(Value::Undefined)
}
/// Elements in which text without markup becomes one text node.
fn plain_context(name: &str) -> bool {
    matches!(name, "div" | "span" | "p" | "a" | "b" | "i" | "li" | "td" | "h1" | "h2" | "h3" | "button" | "label" | "em" | "strong")
}
fn set_outer(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let v = if matches!(arg(args, 0), Value::Null) { vm.new_str("") } else { arg(args, 0) };
    let m = markup_arg(vm, n, v, "Element outerHTML", false)?;
    let Some(parent) = core(vm).doc.parent(n) else { return Ok(Value::Undefined) };
    if matches!(core(vm).doc.node(parent).data, NodeData::Document) {
        return Err(failed(vm, "NoModificationAllowedError", "This element's parent is of type '#document', which is not an element node."));
    }
    let f = legacy_fragment(vm, parent, &m)?;
    core(vm).replace(parent, f, n);
    settle(vm);
    Ok(Value::Undefined)
}

/// Where `insertAdjacent…` puts things: a parent and the next sibling.
fn adjacent(vm: &mut Vm, n: NodeId, place: &str) -> Res<Option<(NodeId, Option<NodeId>)>> {
    let doc = &core(vm).doc;
    Ok(match place.to_ascii_lowercase().as_str() {
        "beforebegin" => doc.parent(n).map(|p| (p, Some(n))),
        "afterend" => doc.parent(n).map(|p| (p, doc.next_sibling(n))),
        "afterbegin" => Some((n, doc.children(n).first().copied())),
        "beforeend" => Some((n, None)),
        _ => {
            let m = format!("The value provided ('{place}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.");
            return Err(failed(vm, "SyntaxError", &m));
        }
    })
}
fn insert_adjacent_html(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let place = text(vm, args, 0)?;
    let m = markup_arg(vm, n, arg(args, 1), "Element insertAdjacentHTML", false)?;
    let Some((parent, before)) = adjacent(vm, n, &place)? else {
        return Err(failed(vm, "NoModificationAllowedError", "The element has no parent."));
    };
    if core(vm).doc.element(parent).is_none() && matches!(core(vm).doc.node(parent).data, NodeData::Document) {
        return Err(failed(vm, "NoModificationAllowedError", "The element has no parent."));
    }
    // Next to `head` or `body`, it is as if in `body`.
    let f = if core(vm).doc.is_html(parent, "html") {
        let body = core(vm).doc.create_element(Namespace::Html, "body", Vec::new());
        let owner = doc_of(core(vm), parent);
        own(core(vm), body, owner);
        legacy_fragment(vm, body, &m)?
    } else {
        legacy_fragment(vm, parent, &m)?
    };
    core(vm).insert(parent, f, before);
    settle(vm);
    Ok(Value::Undefined)
}
fn insert_adjacent_element(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let place = text(vm, args, 0)?;
    let new = node_arg(vm, args, 1)?;
    let Some((parent, before)) = adjacent(vm, n, &place)? else { return Ok(Value::Null) };
    check_insertion(vm, parent, new, before, None)?;
    core(vm).insert(parent, new, before);
    settle(vm);
    Ok(args[1])
}
fn insert_adjacent_text(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let (place, s) = (text(vm, args, 0)?, text(vm, args, 1)?);
    if let Some((parent, before)) = adjacent(vm, n, &place)? {
        let t = core(vm).doc.create(NodeData::Text(s));
        core(vm).insert(parent, t, before);
        settle(vm);
    }
    Ok(Value::Undefined)
}

// ---- copying and comparing ---------------------------------------------

/// Copies a node into the document `owner`.
pub(super) fn clone(vm: &mut Vm, n: NodeId, deep: bool, owner: NodeId) -> NodeId {
    clone_with(vm, n, deep, owner, None, |_, _| false)
}
/// The same, without the descendants that `omit` tells of.
pub(crate) fn clone_with(vm: &mut Vm, n: NodeId, deep: bool, owner: NodeId, home: Option<custom::Home>, omit: fn(&Document, NodeId) -> bool) -> NodeId {
    fn copy(core: &mut Core, n: NodeId, deep: bool, made: &mut Vec<(NodeId, NodeId)>, omit: fn(&Document, NodeId) -> bool) -> NodeId {
        let c = if deep { core.doc.clone_node(n) } else { core.doc.clone_empty(n) };
        made.push((n, c));
        if core.started.contains(&n) {
            core.started.insert(c);
        }
        if deep {
            for k in core.doc.children(n).to_vec() {
                if omit(&core.doc, k) {
                    continue;
                }
                let k = copy(core, k, true, made, omit);
                core.doc.append(c, k);
            }
        }
        // Shadow roots that ask for it are copied too.
        let shadow = core.doc.element(n).and_then(|e| e.shadow).and_then(|s| core.doc.shadow(s).cloned().map(|x| (s, x)));
        if let Some((s, info)) = shadow.filter(|(_, i)| i.clonable) {
            let root = core.doc.attach_shadow(Shadow { host: c, ..info });
            made.push((s, root));
            for k in core.doc.children(s).to_vec() {
                if omit(&core.doc, k) {
                    continue;
                }
                let k = copy(core, k, true, made, omit);
                core.doc.append(root, k);
            }
        }
        c
    }
    let mut made = Vec::new();
    let c = copy(core(vm), n, deep, &mut made, omit);
    if owner != Document::ROOT {
        core(vm).owners.insert(c, owner);
        core(vm).note_xml(c, owner);
    }
    if core(vm).js.custom.is_used() {
        for &(from, to) in &made {
            let core = core(vm);
            // What is in shadow trees keeps having none.
            let outside = core.doc.root(from) == core.doc.root(n);
            custom::copy_home(core, from, to, home.filter(|_| outside));
        }
        let core = core(vm);
        if !core.doc.inert.contains(&core.doc.root(n)) || owner != doc_of(core, n) || home.is_some() {
            let new: Vec<NodeId> = made.iter().map(|m| m.1).collect();
            custom::upgrade_new(core, &new);
        }
    }
    if owner == page(vm) {
        for (_, m) in made {
            prepare_element(vm, m);
        }
        settle(vm);
    }
    c
}

/// What elements need as soon as they exist, even outside the document:
/// images load, custom elements are upgraded, handlers are set.
pub(super) fn prepare_element(vm: &mut Vm, n: NodeId) {
    let core = core(vm);
    let Some(e) = core.doc.element(n) else { return };
    let is_img = e.is_html("img");
    let handlers: Vec<String> =
        e.attrs.iter().filter(|a| a.ns == Namespace::Null && a.name.starts_with("on")).map(|a| a.name.clone()).collect();
    for h in handlers {
        core.after.push_back(After::Handler(n, h));
    }
    if is_img && core.doc.element(n).is_some_and(|e| e.wanted.is_none()) {
        core.image_changed(n);
    }
}

fn same_node(core: &Core, a: NodeId, b: NodeId) -> bool {
    let d = &core.doc;
    let same = match (&d.node(a).data, &d.node(b).data) {
        (NodeData::Element(x), NodeData::Element(y)) => {
            x.ns == y.ns
                && x.prefix == y.prefix
                && x.name == y.name
                && x.attrs.len() == y.attrs.len()
                && x.attrs.iter().all(|a| y.attrs.iter().any(|b| a.ns == b.ns && a.name == b.name && a.value == b.value))
        }
        (NodeData::Text(x), NodeData::Text(y)) | (NodeData::Comment(x), NodeData::Comment(y)) => x == y,
        (NodeData::Doctype(x), NodeData::Doctype(y)) => x == y,
        (
            NodeData::ProcessingInstruction { target, data },
            NodeData::ProcessingInstruction { target: t2, data: d2 },
        ) => target == t2 && data == d2,
        (NodeData::Document, NodeData::Document) => true,
        (NodeData::Fragment | NodeData::Shadow(_), NodeData::Fragment | NodeData::Shadow(_)) => true,
        _ => false,
    };
    same && d.children(a).len() == d.children(b).len()
        && d.children(a).iter().zip(d.children(b)).all(|(&x, &y)| same_node(core, x, y))
}

pub(super) fn compare_position(vm: &mut Vm, this: Value, args: Args) -> Res {
    // An attribute is inside of its element, before what else is there.
    let (first, second) = (collection::attr_of(vm, this), collection::attr_of(vm, arg(args, 0)));
    if first.is_some() || second.is_some() {
        let bits = if vm.strict_eq(this, arg(args, 0)) {
            0
        } else {
            let a = match &first {
                Some(d) => d.owner.get(),
                None => Some(node(vm, this)?),
            };
            let b = match &second {
                Some(d) => d.owner.get(),
                None => Some(node_arg(vm, args, 0)?),
            };
            let doc = &core(vm).doc;
            match (a, b) {
                (Some(a), Some(b)) if doc.root(a) == doc.root(b) => match (&first, &second) {
                    (Some(x), Some(y)) if a == b => {
                        let at = |d: &collection::AttrData| doc.element(a).and_then(|e| e.attrs.iter().position(|t| t.ns == d.name.ns && t.name == d.name.name));
                        32 + if at(y) < at(x) { 2 } else { 4 }
                    }
                    (Some(_), None) if a == b || doc.contains(b, a) => 8 + 2,
                    (None, Some(_)) if a == b || doc.contains(a, b) => 16 + 4,
                    // What is in the element comes after its attributes.
                    _ if a != b && doc.contains(a, b) => 4,
                    _ if a != b && doc.contains(b, a) => 2,
                    _ if doc.precedes(b, a) => 2,
                    _ => 4,
                },
                _ => 1 + 32 + 4,
            }
        };
        return Ok(Value::Num(bits as f64));
    }
    let (a, b) = (node(vm, this)?, node_arg(vm, args, 0)?);
    let doc = &core(vm).doc;
    let bits = if a == b {
        0
    } else if doc.root(a) != doc.root(b) {
        // Any order will do as long as it is always the same.
        if a < b { 1 + 32 + 4 } else { 1 + 32 + 2 }
    } else if doc.contains(b, a) {
        8 + 2
    } else if doc.contains(a, b) {
        16 + 4
    } else if doc.precedes(b, a) {
        2
    } else {
        4
    };
    Ok(Value::Num(bits as f64))
}

fn normalize(vm: &mut Vm, this: Value, _: Args) -> Res {
    let root = node(vm, this)?;
    let core = core(vm);
    // Sections of other text in XML are left alone.
    let is_text = |core: &Core, n: NodeId| matches!(core.doc.node(n).data, NodeData::Text(_)) && !core.doc.cdata.contains(&n);
    let texts: Vec<NodeId> = core.doc.descendants(root).filter(|&n| is_text(core, n)).collect();
    for t in texts {
        // It may have been merged into the one before.
        if t != root && core.doc.parent(t).is_none() {
            continue;
        }
        let mut s = char_data(core, t).unwrap_or("").to_string();
        if s.is_empty() {
            core.remove(t);
            continue;
        }
        while let Some(next) = core.doc.next_sibling(t).filter(|&n| is_text(core, n)) {
            let more = char_data(core, next).unwrap_or("").to_string();
            if !more.is_empty() {
                let at = units(&s);
                s.push_str(&more);
                core.set_data(t, s.clone());
                if let Some(p) = core.doc.parent(next).filter(|_| !core.ranges.is_empty()) {
                    let place = core.doc.index(next) as u32;
                    core.move_places(|(n, i)| if n == next { (t, i + at) } else if (n, i) == (p, place) { (t, at) } else { (n, i) });
                }
            }
            core.remove(next);
        }
    }
    settle(vm);
    Ok(Value::Undefined)
}

fn locate_namespace(core: &Core, n: NodeId, prefix: Option<&str>) -> Option<String> {
    let mut cur = match &core.doc.node(n).data {
        NodeData::Document => core.doc.children(n).iter().copied().find(|&c| core.doc.element(c).is_some()),
        NodeData::Element(_) => Some(n),
        _ => core.doc.parent(n),
    };
    while let Some(n) = cur {
        if let Some(e) = core.doc.element(n) {
            match prefix {
                Some("xml") => return Namespace::Xml.uri().map(str::to_string),
                Some("xmlns") => return Namespace::Xmlns.uri().map(str::to_string),
                _ => {}
            }
            if e.ns != Namespace::Null && e.prefix.as_deref() == prefix {
                return core.doc.namespace_uri(e.ns).map(str::to_string);
            }
            let declared = e.attrs.iter().find(|a| match prefix {
                Some(p) => a.ns == Namespace::Xmlns && a.prefix.is_some() && a.name == p,
                None => a.ns == Namespace::Xmlns && a.prefix.is_none() && a.name == "xmlns",
            });
            if let Some(a) = declared {
                return (!a.value.is_empty()).then(|| a.value.clone());
            }
        }
        cur = core.doc.parent(n);
    }
    None
}
fn lookup_prefix(core: &Core, n: NodeId, ns: &str) -> Option<String> {
    let mut cur = Some(n);
    while let Some(n) = cur {
        if let Some(e) = core.doc.element(n) {
            if core.doc.namespace_uri(e.ns) == Some(ns) && e.prefix.is_some() {
                return e.prefix.as_ref().map(|p| p.to_string());
            }
            if let Some(a) = e.attrs.iter().find(|a| a.ns == Namespace::Xmlns && a.prefix.is_some() && a.value == ns) {
                return Some(a.name.clone());
            }
        }
        cur = core.doc.parent(n);
    }
    None
}

macro_rules! relative {
    ($f:expr) => {
        |vm, this, _| {
            let n = node(vm, this)?;
            let f: fn(&Core, NodeId) -> Option<NodeId> = $f;
            let r = f(core(vm), n);
            Ok(wrap_opt(vm, r))
        }
    };
}
fn element_beside(core: &Core, n: NodeId, step: fn(&Document, NodeId) -> Option<NodeId>) -> Option<NodeId> {
    std::iter::successors(step(&core.doc, n), |&n| step(&core.doc, n)).find(|&n| core.doc.element(n).is_some())
}

const NODE: &[M] = &[
    M::Get("nodeType", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Num(node_type(core(vm), n) as f64))
    }),
    M::Get("nodeName", |vm, this, _| {
        let n = node(vm, this)?;
        let s = node_name(core(vm), n);
        string(vm, s)
    }),
    M::Get("baseURI", |vm, this, _| {
        let n = node(vm, this)?;
        let core = core(vm);
        let d = doc_of(core, n);
        if d == core.doc.page {
            let s = core.base.to_string();
            return string(vm, s);
        }
        let own = core.documents.get(&d).and_then(|i| i.url.clone()).unwrap_or("about:blank".into());
        let base = core.doc.descendants(d).find(|&n| core.doc.is_html(n, "base") && core.doc.attr(n, "href").is_some());
        let base = base.and_then(|b| Url::parse(&own).ok()?.join(core.doc.attr(b, "href")?).ok());
        string(vm, base.map_or(own, |u| u.to_string()))
    }),
    M::Get("isConnected", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Bool(core(vm).doc.is_connected(n)))
    }),
    M::Get("ownerDocument", |vm, this, _| {
        let n = node(vm, this)?;
        if matches!(core(vm).doc.node(n).data, NodeData::Document) {
            return Ok(Value::Null);
        }
        let d = doc_of(core(vm), n);
        Ok(wrap(vm, d))
    }),
    M::Fn("getRootNode", 0, |vm, this, args| {
        let n = node(vm, this)?;
        let composed = flag(vm, arg(args, 0), "composed")?;
        let r = if composed { core(vm).doc.composed_root(n) } else { core(vm).doc.root(n) };
        Ok(wrap(vm, r))
    }),
    M::Get("parentNode", relative!(|c, n| c.doc.parent(n))),
    M::Get("parentElement", relative!(|c, n| c.doc.parent(n).filter(|&p| c.doc.element(p).is_some()))),
    M::Fn("hasChildNodes", 0, |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Bool(!core(vm).doc.children(n).is_empty()))
    }),
    M::Get("childNodes", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(same(vm, n, 0, |vm| new_collection(vm, c::NODE_LIST, Items::Children(n))))
    }),
    M::Get("firstChild", relative!(|c, n| c.doc.children(n).first().copied())),
    M::Get("lastChild", relative!(|c, n| c.doc.children(n).last().copied())),
    M::Get("previousSibling", relative!(|c, n| c.doc.prev_sibling(n))),
    M::Get("nextSibling", relative!(|c, n| c.doc.next_sibling(n))),
    M::GetSet(
        "nodeValue",
        |vm, this, _| {
            let n = node(vm, this)?;
            let s = char_data(core(vm), n).map(str::to_string);
            nullable_string(vm, s)
        },
        set_node_value,
    ),
    M::GetSet(
        "textContent",
        get_text_content,
        set_text_content,
    ),
    M::Fn("normalize", 0, normalize),
    M::Fn("cloneNode", 0, |vm, this, args| {
        let n = node(vm, this)?;
        if matches!(core(vm).doc.node(n).data, NodeData::Shadow(_)) {
            return Err(failed(vm, "NotSupportedError", "ShadowRoot nodes are not clonable."));
        }
        let deep = vm.truthy(arg(args, 0));
        let owner = doc_of(core(vm), n);
        let copy = clone(vm, n, deep, owner);
        if matches!(core(vm).doc.node(n).data, NodeData::Document) {
            let info = core(vm).documents.get(&n).cloned().unwrap_or_default();
            core(vm).documents.insert(copy, info);
            core(vm).note_xml(copy, copy);
        }
        Ok(wrap(vm, copy))
    }),
    M::Fn("isEqualNode", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let Some(o) = optional_node(vm, args, 0)? else { return Ok(Value::Bool(false)) };
        Ok(Value::Bool(same_node(core(vm), n, o)))
    }),
    M::Fn("isSameNode", 1, |vm, this, args| {
        let n = node(vm, this)?;
        Ok(Value::Bool(optional_node(vm, args, 0)? == Some(n)))
    }),
    M::Fn("compareDocumentPosition", 1, compare_position),
    M::Fn("contains", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let o = optional_node(vm, args, 0)?;
        Ok(Value::Bool(o.is_some_and(|o| core(vm).doc.contains(n, o))))
    }),
    M::Fn("lookupPrefix", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let ns = nullable_text(vm, args, 0)?.filter(|n| !n.is_empty());
        let p = ns.and_then(|ns| lookup_prefix(core(vm), n, &ns));
        nullable_string(vm, p)
    }),
    M::Fn("lookupNamespaceURI", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let p = nullable_text(vm, args, 0)?.filter(|n| !n.is_empty());
        let ns = locate_namespace(core(vm), n, p.as_deref());
        nullable_string(vm, ns)
    }),
    M::Fn("isDefaultNamespace", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let ns = nullable_text(vm, args, 0)?.filter(|n| !n.is_empty());
        Ok(Value::Bool(locate_namespace(core(vm), n, None) == ns))
    }),
    M::Fn("insertBefore", 2, insert_before),
    M::Fn("appendChild", 1, append_child),
    M::Fn("replaceChild", 2, replace_child),
    M::Fn("removeChild", 1, remove_child),
    M::Const("ELEMENT_NODE", 1),
    M::Const("ATTRIBUTE_NODE", 2),
    M::Const("TEXT_NODE", 3),
    M::Const("CDATA_SECTION_NODE", 4),
    M::Const("ENTITY_REFERENCE_NODE", 5),
    M::Const("ENTITY_NODE", 6),
    M::Const("PROCESSING_INSTRUCTION_NODE", 7),
    M::Const("COMMENT_NODE", 8),
    M::Const("DOCUMENT_NODE", 9),
    M::Const("DOCUMENT_TYPE_NODE", 10),
    M::Const("DOCUMENT_FRAGMENT_NODE", 11),
    M::Const("NOTATION_NODE", 12),
    M::Const("DOCUMENT_POSITION_DISCONNECTED", 1),
    M::Const("DOCUMENT_POSITION_PRECEDING", 2),
    M::Const("DOCUMENT_POSITION_FOLLOWING", 4),
    M::Const("DOCUMENT_POSITION_CONTAINS", 8),
    M::Const("DOCUMENT_POSITION_CONTAINED_BY", 16),
    M::Const("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
];

/// Members of everything that can have elements as children.
const PARENT_NODE: &[M] = &[
    M::Get("children", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(same(vm, n, 3, |vm| new_collection(vm, c::HTML_COLLECTION, Items::Elements(n))))
    }),
    M::Get("firstElementChild", relative!(|c, n| c.doc.children(n).iter().copied().find(|&n| c.doc.element(n).is_some()))),
    M::Get("lastElementChild", relative!(|c, n| c.doc.children(n).iter().rev().copied().find(|&n| c.doc.element(n).is_some()))),
    M::Get("childElementCount", |vm, this, _| {
        let n = node(vm, this)?;
        let doc = &core(vm).doc;
        Ok(Value::Num(doc.children(n).iter().filter(|&&n| doc.element(n).is_some()).count() as f64))
    }),
    M::Fn("append", 0, append),
    M::Fn("prepend", 0, prepend),
    M::Fn("replaceChildren", 0, replace_children),
    M::Fn("moveBefore", 2, |vm, this, args| {
        let (parent, moved) = (node(vm, this)?, node_arg(vm, args, 0)?);
        let before = optional_node(vm, args, 1)?;
        let core_ = core_ref(vm);
        let doc = &core_.doc;
        let refused = if doc.composed_root(parent) != doc.composed_root(moved) || doc_of(core_, parent) != doc_of(core_, moved) {
            Some("The new parent and the node to be moved are not in the same document or tree.")
        } else if doc.element(moved).is_none() && char_data(core_, moved).is_none() {
            Some("Only elements and character data can be moved.")
        } else {
            None
        };
        check_insertion(vm, parent, moved, before, None)?;
        if let Some(why) = refused {
            return Err(failed(vm, "HierarchyRequestError", why));
        }
        let core_ = core(vm);
        if core_.focused.is_some_and(|f| core_.ancestors(Some(f)).contains(&moved)) {
            for a in core_.ancestors(Some(moved)) {
                core_.touch_feature(a, rustium_css::Feature::Focus);
            }
        }
        core_.moving = true;
        // What is above the page stays there.
        let above: Vec<(NodeId, u8)> = core_.doc.top_layer.iter().map(|&n| (n, core_.doc.element(n).map_or(0, |e| e.state.layer))).collect();
        let r = insert_before(vm, this, args);
        let core_ = core(vm);
        core_.moving = false;
        if above.len() > core_.doc.top_layer.len() {
            for (n, layer) in above {
                if core_.in_page(n) {
                    core_.doc.set_layer(n, layer);
                }
            }
            core_.mark(crate::core::Dirty::Style);
        }
        r?;
        Ok(Value::Undefined)
    }),
    M::Fn("querySelector", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let s = text(vm, args, 0)?;
        let r = select(vm, n, &s, true)?.first().copied();
        Ok(wrap_opt(vm, r))
    }),
    M::Fn("querySelectorAll", 1, |vm, this, args| {
        let n = node(vm, this)?;
        let s = text(vm, args, 0)?;
        let r = select(vm, n, &s, false)?;
        Ok(node_list(vm, r))
    }),
];

/// Members of nodes that can be moved from place to place.
const CHILD_NODE: &[M] = &[
    M::Fn("before", 0, |vm, this, args| beside(vm, this, args, false, false)),
    M::Fn("after", 0, |vm, this, args| beside(vm, this, args, true, false)),
    M::Fn("replaceWith", 0, |vm, this, args| beside(vm, this, args, false, true)),
    M::Fn("remove", 0, |vm, this, _| {
        let n = node(vm, this)?;
        core(vm).remove(n);
        settle(vm);
        Ok(Value::Undefined)
    }),
];
const SIBLINGS: &[M] = &[
    M::Get("previousElementSibling", relative!(|c, n| element_beside(c, n, |d, n| d.prev_sibling(n)))),
    M::Get("nextElementSibling", relative!(|c, n| element_beside(c, n, |d, n| d.next_sibling(n)))),
];

// ---- text --------------------------------------------------------------

/// Length in the units of JavaScript strings.
pub(crate) fn units(s: &str) -> u32 {
    if s.is_ascii() { s.len() as u32 } else { s.encode_utf16().count() as u32 }
}
/// The byte position of an offset in such units.
pub(crate) fn byte_at(s: &str, offset: u32) -> usize {
    if s.is_ascii() {
        return (offset as usize).min(s.len());
    }
    let mut at = 0;
    for (i, c) in s.char_indices() {
        if at >= offset {
            return i;
        }
        at += c.len_utf16() as u32;
    }
    s.len()
}
pub(super) fn substring(s: &str, from: u32, count: u32) -> String {
    let (a, b) = (byte_at(s, from), byte_at(s, from.saturating_add(count)));
    s[a..b.max(a)].to_string()
}

/// Replaces part of the data of a node, moving ranges as needed.
pub(super) fn replace_data(core: &mut Core, n: NodeId, offset: u32, count: u32, new: &str) {
    let Some(old) = char_data(core, n).map(str::to_string) else { return };
    let len = units(&old);
    let offset = offset.min(len);
    let count = count.min(len - offset);
    let (a, b) = (byte_at(&old, offset), byte_at(&old, offset + count));
    let s = format!("{}{new}{}", &old[..a], &old[b..]);
    let added = units(new);
    core.move_places(|(m, i)| {
        if m != n || i <= offset {
            (m, i)
        } else if i <= offset + count {
            (m, offset)
        } else {
            (m, i + added - count)
        }
    });
    core.set_data(n, s);
}
fn data_offset(vm: &mut Vm, n: NodeId, args: Args) -> Res<(u32, u32)> {
    let offset = vm.to_uint32(arg(args, 0))?;
    let len = units(char_data(core(vm), n).unwrap_or(""));
    if offset > len {
        let m = format!("The offset {offset} is greater than the node's length ({len}).");
        return Err(failed(vm, "IndexSizeError", &m));
    }
    let count = if arg(args, 1).is_undefined() { u32::MAX } else { vm.to_uint32(arg(args, 1))? };
    Ok((offset, count))
}
fn char_node(vm: &mut Vm, this: Value) -> Res<NodeId> {
    let n = node(vm, this)?;
    if char_data(core(vm), n).is_none() {
        return Err(illegal(vm));
    }
    Ok(n)
}

const CHARACTER_DATA: &[M] = &[
    M::GetSet(
        "data",
        |vm, this, _| {
            let n = char_node(vm, this)?;
            let s = char_data(core(vm), n).unwrap_or("").to_string();
            string(vm, s)
        },
        set_node_value,
    ),
    M::Get("length", |vm, this, _| {
        let n = char_node(vm, this)?;
        Ok(Value::Num(units(char_data(core(vm), n).unwrap_or("")) as f64))
    }),
    M::Fn("substringData", 2, |vm, this, args| {
        let n = char_node(vm, this)?;
        let (offset, count) = data_offset(vm, n, args)?;
        let s = substring(char_data(core(vm), n).unwrap_or(""), offset, count);
        string(vm, s)
    }),
    M::Fn("appendData", 1, |vm, this, args| {
        let n = char_node(vm, this)?;
        let s = text(vm, args, 0)?;
        replace_data(core(vm), n, u32::MAX, 0, &s);
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("insertData", 2, |vm, this, args| {
        let n = char_node(vm, this)?;
        let offset = data_offset(vm, n, &args[..1])?.0;
        let s = text(vm, args, 1)?;
        replace_data(core(vm), n, offset, 0, &s);
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("deleteData", 2, |vm, this, args| {
        let n = char_node(vm, this)?;
        let (offset, count) = data_offset(vm, n, args)?;
        replace_data(core(vm), n, offset, count, "");
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("replaceData", 3, |vm, this, args| {
        let n = char_node(vm, this)?;
        let (offset, count) = data_offset(vm, n, args)?;
        let s = text(vm, args, 2)?;
        replace_data(core(vm), n, offset, count, &s);
        settle(vm);
        Ok(Value::Undefined)
    }),
];

/// Splits a text node; the second half becomes its next sibling.
pub(super) fn split(core: &mut Core, n: NodeId, offset: u32) -> NodeId {
    let s = char_data(core, n).unwrap_or("").to_string();
    let rest = substring(&s, offset, u32::MAX);
    let new = core.doc.create(NodeData::Text(rest));
    if let Some(p) = core.doc.parent(n) {
        let next = core.doc.next_sibling(n);
        let i = core.doc.index(n) as u32;
        core.insert(p, new, next);
        core.move_places(|(m, k)| {
            if m == n && k > offset {
                (new, k - offset)
            } else if m == p && k == i + 1 {
                (p, k + 1)
            } else {
                (m, k)
            }
        });
    }
    replace_data(core, n, offset, u32::MAX, "");
    new
}

// ---- elements ----------------------------------------------------------

fn lower_name(vm: &mut Vm, n: NodeId, name: String) -> String {
    let core = core(vm);
    if core.doc.element(n).is_some_and(|e| e.ns == Namespace::Html) && is_html_doc(core, n) {
        name.to_ascii_lowercase()
    } else {
        name
    }
}
fn valid_attribute_name(s: &str) -> bool {
    !s.is_empty() && !s.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '=' | '>'))
}
fn valid_element_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => !s.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '>')),
        Some(c) if c == ':' || c == '_' || c as u32 >= 0x80 => {
            chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || c as u32 >= 0x80)
        }
        _ => false,
    }
}
fn bad_name(vm: &mut Vm, name: &str) -> Value {
    let m = format!("'{name}' is not a valid name.");
    failed(vm, "InvalidCharacterError", &m)
}

/// Checks a qualified name with its namespace (§1.4).
fn split_name(vm: &mut Vm, ns: Option<String>, name: &str, element: bool) -> Res<(Namespace, Option<Rc<str>>, String)> {
    let ns = ns.filter(|n| !n.is_empty());
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, name),
    };
    let valid = if element { valid_element_name(local) } else { valid_attribute_name(local) };
    let bad_prefix = prefix.is_some_and(|p| p.is_empty() || p.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '>')));
    if !valid || bad_prefix {
        return Err(bad_name(vm, name));
    }
    let xmlns = name == "xmlns" || prefix == Some("xmlns");
    let wrong = (prefix.is_some() && ns.is_none())
        || (prefix == Some("xml") && ns.as_deref() != Namespace::Xml.uri())
        || (xmlns != (ns.as_deref() == Namespace::Xmlns.uri()));
    if wrong {
        let m = format!("The namespace URI provided ('{}') is not valid for the qualified name provided ('{name}').", ns.unwrap_or_default());
        return Err(failed(vm, "NamespaceError", &m));
    }
    let ns = core(vm).doc.namespace(ns.as_deref().unwrap_or(""));
    Ok((ns, prefix.map(Rc::from), local.to_string()))
}

fn get_attribute(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let name = text(vm, args, 0)?;
    let v = find_attribute(core(vm), n, &name).map(|a| a.value);
    nullable_string(vm, v)
}
fn set_attribute(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let name = text(vm, args, 0)?;
    if !valid_attribute_name(&name) {
        return Err(bad_name(vm, &name));
    }
    let name = lower_name(vm, n, name);
    let value = trusted_value(vm, n, Namespace::Null, &name, arg(args, 1))?;
    let a = match find_attribute(core(vm), n, &name) {
        Some(a) => Attribute { value, ..a },
        None => Attribute::new(name, value),
    };
    core(vm).put_attribute(n, a);
    settle(vm);
    Ok(Value::Undefined)
}
fn drop_attribute(vm: &mut Vm, n: NodeId, name: &str) {
    if let Some(a) = find_attribute(core(vm), n, name) {
        core(vm).remove_attribute(n, a.ns, &a.name);
        if js(vm).attributes.contains_key(&(n.0, a.ns, a.name.clone())) {
            detach_attr(vm, n, a);
        }
        settle(vm);
    }
}
fn toggle_attribute(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let name = text(vm, args, 0)?;
    if !valid_attribute_name(&name) {
        return Err(bad_name(vm, &name));
    }
    let name = lower_name(vm, n, name);
    let has = find_attribute(core(vm), n, &name).is_some();
    let want = if arg(args, 1).is_undefined() { !has } else { vm.truthy(arg(args, 1)) };
    if want && !has {
        core(vm).set_attribute(n, &name, "");
        settle(vm);
    } else if !want && has {
        drop_attribute(vm, n, &name);
    }
    Ok(Value::Bool(want))
}
fn find_ns(vm: &mut Vm, n: NodeId, args: Args) -> Res<Option<Attribute>> {
    let ns = nullable_text(vm, args, 0)?;
    let name = text(vm, args, 1)?;
    let ns = core(vm).doc.namespace(ns.as_deref().unwrap_or(""));
    Ok(core(vm).doc.element(n).and_then(|e| e.attrs.iter().find(|a| a.ns == ns && a.name == name).cloned()))
}
pub(super) fn get_attribute_node_ns(vm: &mut Vm, n: NodeId, args: Args) -> Res {
    Ok(match find_ns(vm, n, args)? {
        Some(a) => attr_object(vm, Some(n), a),
        None => Value::Null,
    })
}

fn attach_shadow(vm: &mut Vm, this: Value, args: Args) -> Res {
    let host = element(vm, this)?;
    let o = arg(args, 0);
    let mode = member(vm, o, "mode")?;
    let mode = vm.to_text(mode)?;
    if !matches!(mode.as_str(), "open" | "closed") {
        let what = call_context(vm);
        return Err(vm.type_error(format!("{what}: The provided value '{mode}' is not a valid enum value of type ShadowRootMode.")));
    }
    let slots = member(vm, o, "slotAssignment")?;
    let slots = if slots.is_undefined() { "named".to_string() } else { vm.to_text(slots)?.to_string() };
    if !matches!(slots.as_str(), "named" | "manual") {
        let what = call_context(vm);
        return Err(vm.type_error(format!("{what}: The provided value '{slots}' is not a valid enum value of type SlotAssignmentMode.")));
    }
    let manual_slots = slots == "manual";
    let reference = member(vm, o, "referenceTarget")?;
    let reference = if reference.is_nullish() { None } else { Some(vm.to_text(reference)?.to_string()) };
    let shadow = Shadow {
        host,
        open: mode == "open",
        delegates_focus: flag(vm, o, "delegatesFocus")?,
        manual_slots,
        clonable: flag(vm, o, "clonable")?,
        serializable: flag(vm, o, "serializable")?,
        declared: false,
        no_registry: false,
        reference,
    };
    let document = doc_of(core(vm), host);
    let home = custom::registry_option(vm, o, document)?;
    if custom::lacks_shadow(vm, host) {
        return Err(failed(vm, "NotSupportedError", "attachShadow() is disabled for this element."));
    }
    let core = core(vm);
    let Some(e) = core.doc.element(host) else { return Ok(Value::Null) };
    if !can_host_shadow(e) {
        return Err(failed(vm, "NotSupportedError", "This element does not support attachShadow"));
    }
    if let Some(s) = e.shadow {
        // Scripts may take over a shadow root that came with the markup.
        if core.doc.shadow(s).is_some_and(|s| s.declared && s.open == shadow.open) {
            if let NodeData::Shadow(s) = &mut core.doc.node_mut(s).data {
                s.declared = false;
            }
            core.remove_children(s);
            settle(vm);
            return Ok(wrap(vm, s));
        }
        return Err(failed(vm, "NotSupportedError", "Shadow root cannot be created on a host which already hosts a shadow tree."));
    }
    let root = core.doc.attach_shadow(shadow);
    let document = doc_of(core, host);
    custom::set_home(core, root, document, home);
    custom::attached_shadow(core, host, root);
    core.touch(|_, t, _| t.mark(host, true));
    Ok(wrap(vm, root))
}

fn by_tag(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let name = text(vm, args, 0)?;
    let lower = if is_html_doc(core(vm), n) { name.to_ascii_lowercase() } else { name.clone() };
    Ok(kept_list(vm, c::HTML_COLLECTION, (n, if name == lower { 0 } else { 4 }, name.clone()), Items::Tag(n, name, lower)))
}
fn by_tag_ns(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let (ns, name) = (nullable_text(vm, args, 0)?, text(vm, args, 1)?);
    let key = format!("{} {name}", ns.as_deref().unwrap_or(""));
    Ok(kept_list(vm, c::HTML_COLLECTION, (n, 1, key), Items::TagNs(n, ns, name)))
}
fn by_class(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = node(vm, this)?;
    let names = text(vm, args, 0)?;
    let list = names.split_ascii_whitespace().map(str::to_string).collect();
    Ok(kept_list(vm, c::HTML_COLLECTION, (n, 2, names), Items::Class(n, list)))
}
/// A list that whoever asks for the same gets again, as long as somebody has it.
fn kept_list(vm: &mut Vm, class: u32, key: (NodeId, u8, String), items: Items) -> Value {
    if let Some(&o) = js(vm).lists.get(&key) {
        return Value::Obj(o);
    }
    let o = new_collection(vm, class, items);
    js(vm).lists.insert(key, o);
    Value::Obj(o)
}
const BY_NAME: &[M] = &[
    M::Fn("getElementsByTagName", 1, by_tag),
    M::Fn("getElementsByTagNameNS", 2, by_tag_ns),
    M::Fn("getElementsByClassName", 1, by_class),
];

fn matches(vm: &mut Vm, this: Value, args: Args) -> Res {
    let n = element(vm, this)?;
    let s = text(vm, args, 0)?;
    let list = parse_selectors(vm, &s)?;
    let core = core(vm);
    let cx = core.match_context();
    cx.scope.set(Some(n));
    Ok(Value::Bool(list.iter().any(|s| s.pseudo.is_none() && s.matches(&core.doc, n, &cx))))
}

const ELEMENT: &[M] = &[
    M::Get("customElementRegistry", custom::custom_element_registry),
    M::Get("namespaceURI", |vm, this, _| {
        let n = element(vm, this)?;
        let doc = &core(vm).doc;
        let ns = doc.element(n).and_then(|e| doc.namespace_uri(e.ns)).map(str::to_string);
        nullable_string(vm, ns)
    }),
    M::Get("prefix", |vm, this, _| {
        let n = element(vm, this)?;
        let p = core(vm).doc.element(n).and_then(|e| e.prefix.as_ref().map(|p| p.to_string()));
        nullable_string(vm, p)
    }),
    M::Get("localName", |vm, this, _| {
        let n = element(vm, this)?;
        let s = core(vm).doc.element(n).map_or(String::new(), |e| e.name.clone());
        string(vm, s)
    }),
    M::Get("tagName", |vm, this, _| {
        let n = element(vm, this)?;
        let s = node_name(core(vm), n);
        string(vm, s)
    }),
    M::Attr("id", "id", Reflect::Text),
    M::Attr("className", "class", Reflect::Text),
    M::Attr("slot", "slot", Reflect::Text),
    M::GetSet(
        "classList",
        |vm, this, _| {
            let n = element(vm, this)?;
            Ok(token_list(vm, n, "class", 4))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let s = text(vm, args, 0)?;
            core(vm).set_attribute(n, "class", &s);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet(
        "part",
        |vm, this, _| {
            let n = element(vm, this)?;
            Ok(token_list(vm, n, "part", 5))
        },
        |vm, this, args| {
            let n = element(vm, this)?;
            let s = text(vm, args, 0)?;
            core(vm).set_attribute(n, "part", &s);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Get("attributes", |vm, this, _| {
        let n = element(vm, this)?;
        Ok(attributes(vm, n))
    }),
    M::Fn("hasAttributes", 0, |vm, this, _| {
        let n = element(vm, this)?;
        Ok(Value::Bool(core(vm).doc.element(n).is_some_and(|e| !e.attrs.is_empty())))
    }),
    M::Fn("getAttributeNames", 0, |vm, this, _| {
        let n = element(vm, this)?;
        let names: Vec<String> = core(vm).doc.element(n).map_or(Vec::new(), |e| e.attrs.iter().map(|a| a.qualified()).collect());
        let names = names.into_iter().map(|n| vm.new_str(n)).collect();
        Ok(Value::Obj(vm.new_array(names)))
    }),
    M::Fn("getAttribute", 1, get_attribute),
    M::Fn("getAttributeNS", 2, |vm, this, args| {
        let n = element(vm, this)?;
        let v = find_ns(vm, n, args)?.map(|a| a.value);
        nullable_string(vm, v)
    }),
    M::Fn("setAttribute", 2, set_attribute),
    M::Fn("setAttributeNS", 3, |vm, this, args| {
        let n = element(vm, this)?;
        let ns = nullable_text(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        let (ns, prefix, name) = split_name(vm, ns, &name, false)?;
        let value = trusted_value(vm, n, ns, &name, arg(args, 2))?;
        core(vm).put_attribute(n, Attribute { ns, prefix, name, value });
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("removeAttribute", 1, |vm, this, args| {
        let n = element(vm, this)?;
        let name = text(vm, args, 0)?;
        drop_attribute(vm, n, &name);
        Ok(Value::Undefined)
    }),
    M::Fn("removeAttributeNS", 2, |vm, this, args| {
        let n = element(vm, this)?;
        if let Some(a) = find_ns(vm, n, args)? {
            core(vm).remove_attribute(n, a.ns, &a.name);
            settle(vm);
        }
        Ok(Value::Undefined)
    }),
    M::Fn("toggleAttribute", 1, toggle_attribute),
    M::Fn("hasAttribute", 1, |vm, this, args| {
        let n = element(vm, this)?;
        let name = text(vm, args, 0)?;
        Ok(Value::Bool(find_attribute(core(vm), n, &name).is_some()))
    }),
    M::Fn("hasAttributeNS", 2, |vm, this, args| {
        let n = element(vm, this)?;
        Ok(Value::Bool(find_ns(vm, n, args)?.is_some()))
    }),
    M::Fn("getAttributeNode", 1, |vm, this, args| {
        let n = element(vm, this)?;
        let name = text(vm, args, 0)?;
        Ok(match find_attribute(core(vm), n, &name) {
            Some(a) => attr_object(vm, Some(n), a),
            None => Value::Null,
        })
    }),
    M::Fn("getAttributeNodeNS", 2, |vm, this, args| {
        let n = element(vm, this)?;
        get_attribute_node_ns(vm, n, args)
    }),
    M::Fn("setAttributeNode", 1, |vm, this, args| {
        let n = element(vm, this)?;
        attach_attr(vm, n, arg(args, 0))
    }),
    M::Fn("setAttributeNodeNS", 1, |vm, this, args| {
        let n = element(vm, this)?;
        attach_attr(vm, n, arg(args, 0))
    }),
    M::Fn("removeAttributeNode", 1, |vm, this, args| {
        let n = element(vm, this)?;
        let Ok(d) = host_data::<AttrData>(vm, arg(args, 0)) else { return Err(wrong_type(vm, 0, "Attr")) };
        if d.owner.get() != Some(n) {
            return Err(failed(vm, "NotFoundError", "The node provided is owned by another element."));
        }
        if let Some(a) = core(vm).remove_attribute(n, d.name.ns, &d.name.name) {
            detach_attr(vm, n, a);
        }
        settle(vm);
        Ok(arg(args, 0))
    }),
    M::Fn("attachShadow", 1, attach_shadow),
    M::Get("shadowRoot", relative!(|c, n| {
        c.doc.element(n)?.shadow.filter(|&s| c.doc.shadow(s).is_some_and(|s| s.open))
    })),
    M::Get("assignedSlot", relative!(|c, n| {
        c.doc.assigned_slot(n).filter(|&s| c.doc.shadow(c.doc.root(s)).is_some_and(|s| s.open))
    })),
    M::Fn("closest", 1, |vm, this, args| {
        let n = element(vm, this)?;
        let s = text(vm, args, 0)?;
        let list = parse_selectors(vm, &s)?;
        let core = core(vm);
        let cx = core.match_context();
        cx.scope.set(Some(n));
        let found = std::iter::successors(Some(n), |&n| core.doc.parent(n)).find(|&a| {
            core.doc.element(a).is_some() && list.iter().any(|s| s.pseudo.is_none() && s.matches(&core.doc, a, &cx))
        });
        Ok(wrap_opt(vm, found))
    }),
    M::Fn("matches", 1, matches),
    M::Fn("webkitMatchesSelector", 1, matches),
    M::GetSet("innerHTML", get_inner, set_inner),
    M::Fn("getHTML", 0, get_html),
    M::GetSet(
        "outerHTML",
        |vm, this, _| {
            let n = element(vm, this)?;
            let core = core(vm);
            let s = if is_html_doc(core, n) { core.doc.outer_html(n) } else { core.doc.outer_xml(n) };
            string(vm, s)
        },
        set_outer,
    ),
    M::Fn("insertAdjacentHTML", 2, insert_adjacent_html),
    M::Fn("insertAdjacentElement", 2, insert_adjacent_element),
    M::Fn("insertAdjacentText", 2, insert_adjacent_text),
    M::Fn("setPointerCapture", 1, |_, _, _| Ok(Value::Undefined)),
    M::Fn("releasePointerCapture", 1, |_, _, _| Ok(Value::Undefined)),
    M::Fn("hasPointerCapture", 1, |_, _, _| Ok(Value::Bool(false))),
    M::Attr("role", "role", Reflect::Nullable),
    M::Attr("ariaAtomic", "aria-atomic", Reflect::Nullable),
    M::Attr("ariaAutoComplete", "aria-autocomplete", Reflect::Nullable),
    M::Attr("ariaBusy", "aria-busy", Reflect::Nullable),
    M::Attr("ariaChecked", "aria-checked", Reflect::Nullable),
    M::Attr("ariaColCount", "aria-colcount", Reflect::Nullable),
    M::Attr("ariaColIndex", "aria-colindex", Reflect::Nullable),
    M::Attr("ariaColIndexText", "aria-colindextext", Reflect::Nullable),
    M::Attr("ariaRowIndexText", "aria-rowindextext", Reflect::Nullable),
    M::Attr("elementTiming", "elementtiming", Reflect::Text),
    M::Attr("ariaColSpan", "aria-colspan", Reflect::Nullable),
    M::Attr("ariaCurrent", "aria-current", Reflect::Nullable),
    M::Attr("ariaDescription", "aria-description", Reflect::Nullable),
    M::Attr("ariaDisabled", "aria-disabled", Reflect::Nullable),
    M::Attr("ariaExpanded", "aria-expanded", Reflect::Nullable),
    M::Attr("ariaHasPopup", "aria-haspopup", Reflect::Nullable),
    M::Attr("ariaHidden", "aria-hidden", Reflect::Nullable),
    M::Attr("ariaInvalid", "aria-invalid", Reflect::Nullable),
    M::Attr("ariaKeyShortcuts", "aria-keyshortcuts", Reflect::Nullable),
    M::Attr("ariaLabel", "aria-label", Reflect::Nullable),
    M::Attr("ariaLevel", "aria-level", Reflect::Nullable),
    M::Attr("ariaLive", "aria-live", Reflect::Nullable),
    M::Attr("ariaModal", "aria-modal", Reflect::Nullable),
    M::Attr("ariaMultiLine", "aria-multiline", Reflect::Nullable),
    M::Attr("ariaMultiSelectable", "aria-multiselectable", Reflect::Nullable),
    M::Attr("ariaOrientation", "aria-orientation", Reflect::Nullable),
    M::Attr("ariaBrailleLabel", "aria-braillelabel", Reflect::Nullable),
    M::Attr("ariaBrailleRoleDescription", "aria-brailleroledescription", Reflect::Nullable),
    M::Attr("ariaPlaceholder", "aria-placeholder", Reflect::Nullable),
    M::Attr("ariaPosInSet", "aria-posinset", Reflect::Nullable),
    M::Attr("ariaPressed", "aria-pressed", Reflect::Nullable),
    M::Attr("ariaReadOnly", "aria-readonly", Reflect::Nullable),
    M::Attr("ariaRelevant", "aria-relevant", Reflect::Nullable),
    M::Attr("ariaRequired", "aria-required", Reflect::Nullable),
    M::Attr("ariaRoleDescription", "aria-roledescription", Reflect::Nullable),
    M::Attr("ariaRowCount", "aria-rowcount", Reflect::Nullable),
    M::Attr("ariaRowIndex", "aria-rowindex", Reflect::Nullable),
    M::Attr("ariaRowSpan", "aria-rowspan", Reflect::Nullable),
    M::Attr("ariaSelected", "aria-selected", Reflect::Nullable),
    M::Attr("ariaSetSize", "aria-setsize", Reflect::Nullable),
    M::Attr("ariaSort", "aria-sort", Reflect::Nullable),
    M::Attr("ariaValueMax", "aria-valuemax", Reflect::Nullable),
    M::Attr("ariaValueMin", "aria-valuemin", Reflect::Nullable),
    M::Attr("ariaValueNow", "aria-valuenow", Reflect::Nullable),
    M::Attr("ariaValueText", "aria-valuetext", Reflect::Nullable),
];

// ---- documents ---------------------------------------------------------

/// Makes a node belong to a document other than the page's.
pub(crate) fn own(core: &mut Core, n: NodeId, document: NodeId) {
    if document != Document::ROOT {
        core.owners.insert(n, document);
    }
    core.note_xml(n, document);
}

fn create_element(vm: &mut Vm, this: Value, args: Args) -> Res {
    let d = node(vm, this)?;
    let name = text(vm, args, 0)?;
    if !valid_element_name(&name) {
        let m = format!("The tag name provided ('{name}') is not a valid name.");
        return Err(failed(vm, "InvalidCharacterError", &m));
    }
    let html = !core(vm).is_xml(d);
    let name = if html { name.to_ascii_lowercase() } else { name };
    let (is, home) = match arg(args, 1) {
        o @ Value::Obj(_) => element_options(vm, d, o)?,
        _ => (None, None),
    };
    let xhtml = html || core(vm).documents.get(&d).is_some_and(|i| i.mime == "application/xhtml+xml");
    if !xhtml {
        let core = core(vm);
        let n = core.doc.create_element(Namespace::Null, &name, Vec::new());
        own(core, n, d);
        custom::set_home(core, n, d, home);
        return Ok(wrap(vm, n));
    }
    custom::create(vm, d, &name, None, is, home)
}
fn element_options(vm: &mut Vm, d: NodeId, o: Value) -> Res<(Option<String>, Option<custom::Home>)> {
    let home = custom::registry_option(vm, o, d)?;
    let is = match member(vm, o, "is")? {
        Value::Undefined => None,
        is => Some(vm.to_text(is)?),
    };
    if is.is_some() && home.is_some() {
        return Err(failed(vm, "NotSupportedError", "The options 'is' and 'customElementRegistry' cannot be used together."));
    }
    Ok((is, home))
}

fn create_element_ns(vm: &mut Vm, this: Value, args: Args) -> Res {
    let d = node(vm, this)?;
    let ns = nullable_text(vm, args, 0)?;
    let name = text(vm, args, 1)?;
    let (ns, prefix, name) = split_name(vm, ns, &name, true)?;
    let (is, home) = match arg(args, 2) {
        o @ Value::Obj(_) => element_options(vm, d, o)?,
        _ => (None, None),
    };
    if ns == Namespace::Html {
        return custom::create(vm, d, &name, prefix, is, home);
    }
    let core = core(vm);
    let n = core.doc.create_element(ns, &name, Vec::new());
    if let Some(e) = core.doc.element_mut(n) {
        e.prefix = prefix;
    }
    own(core, n, d);
    custom::set_home(core, n, d, home);
    Ok(wrap(vm, n))
}

fn create_node(vm: &mut Vm, this: Value, data: NodeData) -> Res {
    let d = node(vm, this)?;
    let n = core(vm).doc.create(data);
    own(core(vm), n, d);
    Ok(wrap(vm, n))
}

fn adopt(vm: &mut Vm, this: Value, args: Args) -> Res {
    let d = node(vm, this)?;
    let n = node_arg(vm, args, 0)?;
    if matches!(core(vm).doc.node(n).data, NodeData::Document) {
        return Err(failed(vm, "NotSupportedError", "The node provided is of type '#document', which may not be adopted."));
    }
    if core(vm).doc.shadow(n).is_some() {
        return Err(failed(vm, "HierarchyRequestError", "The node provided is a shadow root, which may not be adopted."));
    }
    let core_ = core(vm);
    let from = doc_of(core_, n);
    core_.remove(n);
    core_.owners.remove(&n);
    own(core_, n, d);
    if from != d {
        core_.custom_adopted(n, from, d);
        for i in core_.doc.descendants(n).filter(|&i| core_.doc.is_html(i, "img")).collect::<Vec<_>>() {
            core_.image_changed(i);
        }
    }
    settle(vm);
    Ok(args[0])
}

fn html_child(core: &Core, d: NodeId, names: &[&str]) -> Option<NodeId> {
    let root = core.doc.children(d).iter().copied().find(|&n| core.doc.is_html(n, "html"))?;
    core.doc.children(root).iter().copied().find(|&n| names.iter().any(|x| core.doc.is_html(n, x)))
}
fn title_element(core: &Core, d: NodeId) -> Option<NodeId> {
    if let Some(svg) = svg_root(core, d) {
        return core.doc.children(svg).iter().copied().find(|&n| core.doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && e.name == "title"));
    }
    core.doc.descendants(d).find(|&n| core.doc.is_html(n, "title"))
}
/// The `<svg>` that a document is all about.
fn svg_root(core: &Core, d: NodeId) -> Option<NodeId> {
    core.doc.children(d).iter().copied().find(|&n| core.doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && e.name == "svg"))
}

fn set_body(vm: &mut Vm, this: Value, args: Args) -> Res {
    let d = node(vm, this)?;
    let new = optional_node(vm, args, 0)?.filter(|&n| core(vm).doc.is_html(n, "body") || core(vm).doc.is_html(n, "frameset"));
    let Some(new) = new else {
        return Err(failed(vm, "HierarchyRequestError", "The new body element is of the wrong type."));
    };
    let core_ = core(vm);
    match html_child(core_, d, &["body", "frameset"]) {
        Some(old) if old == new => {}
        Some(old) => {
            let (p, next) = (core_.doc.parent(old), core_.doc.next_sibling(old));
            core_.remove(old);
            if let Some(p) = p {
                core_.insert(p, new, next);
            }
        }
        None => match core_.doc.children(d).iter().copied().find(|&n| core_.doc.element(n).is_some()) {
            Some(root) => core_.insert(root, new, None),
            None => return Err(failed(vm, "HierarchyRequestError", "No document element exists.")),
        },
    }
    settle(vm);
    Ok(Value::Undefined)
}

fn set_title(vm: &mut Vm, this: Value, args: Args) -> Res {
    let d = node(vm, this)?;
    let s = text(vm, args, 0)?;
    let core = core(vm);
    let t = match title_element(core, d) {
        Some(t) => t,
        None if svg_root(core, d).is_some() => {
            let Some(root) = svg_root(core, d) else { return Ok(Value::Undefined) };
            let t = core.doc.create_element(Namespace::Svg, "title", Vec::new());
            let first = core.doc.children(root).first().copied();
            core.insert(root, t, first);
            t
        }
        None => {
            let Some(head) = html_child(core, d, &["head"]) else { return Ok(Value::Undefined) };
            let t = core.doc.create_element(Namespace::Html, "title", Vec::new());
            core.insert(head, t, None);
            t
        }
    };
    set_text(core, t, &s);
    settle(vm);
    Ok(Value::Undefined)
}

fn is_link(core: &Core, n: NodeId) -> bool {
    core.doc.element(n).is_some_and(rustium_css::selector::is_link)
}
macro_rules! collection {
    ($purpose:literal, $f:expr) => {
        |vm, this, _| {
            let d = node(vm, this)?;
            Ok(same(vm, d, $purpose, |vm| new_collection(vm, c::HTML_COLLECTION, Items::Where(d, $f))))
        }
    };
}

/// A new document in the same world.
pub(crate) fn new_document(core: &mut Core, mime: &str) -> NodeId {
    let d = core.doc.create(NodeData::Document);
    core.documents.insert(d, crate::core::DocInfo { mime: mime.into(), ..Default::default() });
    core.note_xml(d, d);
    d
}
/// Parses a complete HTML document without running its scripts.
pub(crate) fn parse_document(core: &mut Core, html: &str, shadow_roots: bool, sieve: Option<Rc<Sieve>>) -> NodeId {
    let options = rustium_html::Options { scripting: false, shadow_roots };
    let mut p = rustium_html::TreeBuilder::new(html, &options);
    p.sieve = sieve;
    let parsed = p.parse_document();
    let d = new_document(core, "text/html");
    if let Some(i) = core.documents.get_mut(&d) {
        i.quirks = parsed.quirks == rustium_dom::QuirksMode::Quirks;
    }
    for &n in parsed.children(Document::ROOT) {
        let n = core.doc.import(&parsed, n);
        core.doc.append(d, n);
    }
    keep_from_running(core, d);
    d
}
/// The scripts below a node never run, wherever they go.
pub(crate) fn keep_from_running(core: &mut Core, n: NodeId) {
    let is_script = |&n: &NodeId| core.doc.element(n).is_some_and(|e| e.name == "script");
    let scripts: Vec<NodeId> = core.doc.descendants(n).filter(is_script).collect();
    core.started.extend(scripts);
}

fn charset(vm: &mut Vm, this: Value, _: Args) -> Res {
    let d = node(vm, this)?;
    let name = core(vm).documents.get(&d).map_or("UTF-8", |i| i.charset);
    string(vm, name)
}

const DOCUMENT: &[M] = &[
    M::Get("implementation", |vm, this, _| {
        let d = node(vm, this)?;
        Ok(same(vm, d, 6, |vm| new_object(vm, c::DOM_IMPLEMENTATION, d.0 as u64, None)))
    }),
    M::Get("compatMode", |vm, this, _| {
        let d = node(vm, this)?;
        let quirks = if d == page(vm) { core(vm).quirks() } else { core(vm).documents.get(&d).is_some_and(|i| i.quirks) };
        string(vm, if quirks { "BackCompat" } else { "CSS1Compat" })
    }),
    M::Get("characterSet", charset),
    M::Get("charset", charset),
    M::Get("inputEncoding", charset),
    M::Get("contentType", |vm, this, _| {
        let d = node(vm, this)?;
        let mime = core(vm).documents.get(&d).map_or("text/html".to_string(), |i| i.mime.clone());
        string(vm, mime)
    }),
    M::Get("doctype", relative!(|c, d| c.doc.children(d).iter().copied().find(|&n| matches!(c.doc.node(n).data, NodeData::Doctype(_))))),
    M::Get("rootElement", relative!(|c, d| c.doc.children(d).iter().copied().find(|&n| c.doc.element(n).is_some()).filter(|&n| c.doc.element(n).is_some_and(|e| e.ns == Namespace::Svg && e.name == "svg")))),
    M::Get("documentElement", relative!(|c, d| c.doc.children(d).iter().copied().find(|&n| c.doc.element(n).is_some()))),
    M::Fn("createElement", 1, create_element),
    M::Fn("createElementNS", 2, create_element_ns),
    M::Fn("createDocumentFragment", 0, |vm, this, _| create_node(vm, this, NodeData::Fragment)),
    M::Fn("createTextNode", 1, |vm, this, args| {
        let s = text(vm, args, 0)?;
        create_node(vm, this, NodeData::Text(s))
    }),
    M::Fn("createCDATASection", 1, |vm, this, args| {
        let d = node(vm, this)?;
        if !core(vm).is_xml(d) {
            return Err(failed(vm, "NotSupportedError", "This operation is not supported for HTML documents."));
        }
        let s = text(vm, args, 0)?;
        if s.contains("]]>") {
            return Err(failed(vm, "InvalidCharacterError", "The data provided contains ']]>'."));
        }
        let n = core(vm).doc.create(NodeData::Text(s));
        core(vm).doc.cdata.insert(n);
        own(core(vm), n, d);
        Ok(wrap(vm, n))
    }),
    M::Fn("createComment", 1, |vm, this, args| {
        let s = text(vm, args, 0)?;
        create_node(vm, this, NodeData::Comment(s))
    }),
    M::Fn("createProcessingInstruction", 2, |vm, this, args| {
        let (target, data) = (text(vm, args, 0)?, text(vm, args, 1)?);
        if !rustium_dom::is_xml_name(&target) || data.contains("?>") {
            return Err(bad_name(vm, &target));
        }
        create_node(vm, this, NodeData::ProcessingInstruction { target: target.into(), data })
    }),
    M::Fn("createAttribute", 1, |vm, this, args| {
        let d = node(vm, this)?;
        let name = text(vm, args, 0)?;
        if !valid_attribute_name(&name) {
            return Err(bad_name(vm, &name));
        }
        let name = if core(vm).is_xml(d) { name } else { name.to_ascii_lowercase() };
        Ok(attr_object(vm, None, Attribute::new(name, "")))
    }),
    M::Fn("createAttributeNS", 2, |vm, _, args| {
        let ns = nullable_text(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        let (ns, prefix, name) = split_name(vm, ns, &name, false)?;
        Ok(attr_object(vm, None, Attribute { ns, prefix, name, value: String::new() }))
    }),
    M::Fn("createEvent", 1, event::create_event),
    M::Fn("importNode", 1, |vm, this, args| {
        let d = node(vm, this)?;
        let n = node_arg(vm, args, 0)?;
        if matches!(core(vm).doc.node(n).data, NodeData::Document | NodeData::Shadow(_)) {
            return Err(failed(vm, "NotSupportedError", "The node provided is of a type which may not be imported."));
        }
        let deep = match arg(args, 1) {
            o @ Value::Obj(_) => !flag(vm, o, "selfOnly")?,
            v => vm.truthy(v),
        };
        let home = custom::registry_option(vm, arg(args, 1), d)?.unwrap_or_else(|| custom::home_of(core(vm), d));
        let home = Some(home);
        let copy = clone_with(vm, n, deep, d, home, |_, _| false);
        Ok(wrap(vm, copy))
    }),
    M::Get("customElementRegistry", custom::custom_element_registry),
    M::Fn("adoptNode", 1, adopt),
    M::GetSet(
        "title",
        |vm, this, _| {
            let d = node(vm, this)?;
            let core = core(vm);
            let t = title_element(core, d).map(|t| core.doc.text_content(t)).unwrap_or_default();
            let t = t.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            string(vm, t)
        },
        set_title,
    ),
    M::GetSet("body", relative!(|c, d| html_child(c, d, &["body", "frameset"])), set_body),
    M::Get("head", relative!(|c, d| html_child(c, d, &["head"]))),
    M::Get("images", collection!(10, |c, n| c.doc.is_html(n, "img"))),
    M::Get("embeds", collection!(11, |c, n| c.doc.is_html(n, "embed"))),
    M::Get("plugins", collection!(11, |c, n| c.doc.is_html(n, "embed"))),
    M::Get("links", collection!(13, is_link)),
    M::Get("forms", collection!(14, |c, n| c.doc.is_html(n, "form"))),
    M::Get("scripts", collection!(15, |c, n| c.doc.is_html(n, "script"))),
    M::Get("anchors", collection!(16, |c, n| c.doc.is_html(n, "a") && c.doc.attr(n, "name").is_some())),
    M::Get("applets", collection!(17, |_, _| false)),
    M::Get("all", |vm, this, _| {
        let d = node(vm, this)?;
        let v = same(vm, d, 18, |vm| new_collection(vm, c::HTML_ALL, Items::Where(d, |_, _| true)));
        // Scripts that look for old browsers do not see it.
        vm.undefined_like = v.as_obj();
        Ok(v)
    }),
    M::Fn("getElementsByName", 1, |vm, this, args| {
        let d = node(vm, this)?;
        let name = text(vm, args, 0)?;
        Ok(kept_list(vm, c::NODE_LIST, (d, 3, name.clone()), Items::Name(d, name)))
    }),
    M::GetSet(
        "dir",
        |vm, this, _| {
            let d = node(vm, this)?;
            let core = core(vm);
            let root = core.doc.children(d).iter().copied().find(|&n| core.doc.is_html(n, "html"));
            let v = root.and_then(|r| core.doc.attr(r, "dir")).unwrap_or("").to_ascii_lowercase();
            string(vm, if matches!(v.as_str(), "ltr" | "rtl" | "auto") { v } else { String::new() })
        },
        |vm, this, args| {
            let d = node(vm, this)?;
            let v = text(vm, args, 0)?;
            let core_ = core(vm);
            if let Some(r) = core_.doc.children(d).iter().copied().find(|&n| core_.doc.is_html(n, "html")) {
                core_.set_attribute(r, "dir", &v);
                settle(vm);
            }
            Ok(Value::Undefined)
        },
    ),
];

const BY_ID: &[M] = &[M::Fn("getElementById", 1, |vm, this, args| {
    let r = node(vm, this)?;
    let id = text(vm, args, 0)?;
    let n = if id.is_empty() { None } else { core(vm).doc.by_id(r, &id) };
    Ok(wrap_opt(vm, n))
})];

const SHADOW_ROOT: &[M] = &[
    M::Get("customElementRegistry", custom::custom_element_registry),
    M::Get("host", relative!(|c, n| c.doc.shadow(n).map(|s| s.host))),
    M::Get("mode", |vm, this, _| {
        let n = node(vm, this)?;
        let open = core(vm).doc.shadow(n).is_some_and(|s| s.open);
        string(vm, if open { "open" } else { "closed" })
    }),
    M::Get("delegatesFocus", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Bool(core(vm).doc.shadow(n).is_some_and(|s| s.delegates_focus)))
    }),
    M::Get("clonable", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Bool(core(vm).doc.shadow(n).is_some_and(|s| s.clonable)))
    }),
    M::Get("serializable", |vm, this, _| {
        let n = node(vm, this)?;
        Ok(Value::Bool(core(vm).doc.shadow(n).is_some_and(|s| s.serializable)))
    }),
    M::Get("slotAssignment", |vm, this, _| {
        let n = node(vm, this)?;
        let manual = core(vm).doc.shadow(n).is_some_and(|s| s.manual_slots);
        string(vm, if manual { "manual" } else { "named" })
    }),
    M::GetSet(
        "referenceTarget",
        |vm, this, _| {
            let n = node(vm, this)?;
            match core(vm).doc.shadow(n).and_then(|s| s.reference.clone()) {
                Some(id) => string(vm, id.as_str()),
                None => Ok(Value::Null),
            }
        },
        |vm, this, args| {
            let n = node(vm, this)?;
            let id = nullable_text(vm, args, 0)?.map(|t| t.to_string());
            let core = core(vm);
            if let NodeData::Shadow(s) = &mut core.doc.node_mut(n).data {
                s.reference = id;
            }
            core.mark(crate::core::Dirty::Style);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::GetSet("innerHTML", get_inner, set_inner),
    M::Fn("getHTML", 0, get_html),
];

macro_rules! doctype {
    ($part:ident) => {
        |vm, this, _| {
            let n = node(vm, this)?;
            let s = match &core(vm).doc.node(n).data {
                NodeData::Doctype(d) => d.$part.clone(),
                _ => return Err(illegal(vm)),
            };
            string(vm, s)
        }
    };
}

const IMPLEMENTATION: &[M] = &[
    M::Fn("createDocumentType", 3, |vm, this, args| {
        let d = NodeId(host_object(vm, this).map_or(0, |h| h.id) as u32);
        let (name, public_id, system_id) = (text(vm, args, 0)?, text(vm, args, 1)?, text(vm, args, 2)?);
        if name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '>')) {
            return Err(bad_name(vm, &name));
        }
        let n = core(vm).doc.create(NodeData::Doctype(Box::new(rustium_dom::Doctype { name, public_id, system_id })));
        own(core(vm), n, d);
        Ok(wrap(vm, n))
    }),
    M::Fn("createDocument", 2, |vm, _, args| {
        let ns = nullable_text(vm, args, 0)?;
        let name = text_or_empty(vm, args, 1)?;
        let doctype = optional_node(vm, args, 2)?;
        let mime = match ns.as_deref() {
            Some("http://www.w3.org/1999/xhtml") => "application/xhtml+xml",
            Some("http://www.w3.org/2000/svg") => "image/svg+xml",
            _ => "application/xml",
        };
        let parts = if name.is_empty() { None } else { Some(split_name(vm, ns, &name, true)?) };
        let core = core(vm);
        let d = new_document(core, mime);
        if let Some(t) = doctype {
            core.doc.detach(t);
            core.doc.append(d, t);
        }
        if let Some((ns, prefix, name)) = parts {
            let n = core.doc.create_element(ns, &name, Vec::new());
            if let Some(e) = core.doc.element_mut(n) {
                e.prefix = prefix;
            }
            core.doc.append(d, n);
        }
        Ok(wrap(vm, d))
    }),
    M::Fn("createHTMLDocument", 0, |vm, _, args| {
        let title = if arg(args, 0).is_undefined() { None } else { Some(text(vm, args, 0)?) };
        let core = core(vm);
        let d = parse_document(core, "<!DOCTYPE html><html><head></head><body></body></html>", false, None);
        if let (Some(t), Some(head)) = (title, html_child(core, d, &["head"])) {
            let e = core.doc.create_element(Namespace::Html, "title", Vec::new());
            let s = core.doc.create(NodeData::Text(t));
            core.doc.append(e, s);
            core.doc.append(head, e);
        }
        Ok(wrap(vm, d))
    }),
    M::Fn("hasFeature", 0, |_, _, _| Ok(Value::Bool(true))),
];

fn new_node(vm: &mut Vm, data: NodeData) -> Res {
    let n = core(vm).doc.create(data);
    let d = page(vm);
    own(core(vm), n, d);
    let class = class_of(core(vm), n);
    let v = construct(vm, class, n.0 as u64, None)?;
    if let Some(o) = v.as_obj() {
        set_wrapper(vm, n, o);
    }
    Ok(v)
}
fn optional_data(vm: &mut Vm, args: Args) -> Res<String> {
    if arg(args, 0).is_undefined() { Ok(String::new()) } else { text(vm, args, 0) }
}

/// Sets `Symbol.unscopables`, which hides members from `with`.
pub(super) fn install(vm: &mut Vm) {
    const CHILD: &[&str] = &["after", "before", "remove", "replaceWith"];
    const PARENT: &[&str] = &["append", "prepend", "replaceChildren"];
    for (class, names) in [
        (c::ELEMENT, &["after", "append", "before", "prepend", "remove", "replaceChildren", "replaceWith", "slot"][..]),
        (c::DOCUMENT, &["append", "fullscreen", "prepend", "replaceChildren"]),
        (c::DOCUMENT_FRAGMENT, PARENT),
        (c::CHARACTER_DATA, CHILD),
        (c::DOCUMENT_TYPE, CHILD),
    ] {
        let object = vm.new_with(None, Kind::Ordinary);
        for name in names {
            let key = vm.heap.key(name);
            vm.put(object, key, Value::Bool(true), WEC);
        }
        let proto = js(vm).protos[class as usize];
        vm.put(proto, PropKey::Sym(SYM_UNSCOPABLES), Value::Obj(object), C);
    }
}

const fn def(class: u32, members: &'static [M]) -> Def {
    Def { class, ctor: None, members }
}

pub(super) const DEFS: &[Def] = &[
    def(c::NODE, NODE),
    def(c::ELEMENT, ELEMENT),
    def(c::ELEMENT, PARENT_NODE),
    def(c::ELEMENT, CHILD_NODE),
    def(c::ELEMENT, SIBLINGS),
    def(c::ELEMENT, BY_NAME),
    def(c::CHARACTER_DATA, CHARACTER_DATA),
    def(c::CHARACTER_DATA, CHILD_NODE),
    def(c::CHARACTER_DATA, SIBLINGS),
    def(c::DOCUMENT_TYPE, CHILD_NODE),
    def(
        c::DOCUMENT_TYPE,
        &[M::Get("name", doctype!(name)), M::Get("publicId", doctype!(public_id)), M::Get("systemId", doctype!(system_id))],
    ),
    Def {
        class: c::TEXT,
        ctor: Some((0, |vm, _, args| {
            let s = optional_data(vm, args)?;
            new_node(vm, NodeData::Text(s))
        })),
        members: &[
            M::Fn("splitText", 1, |vm, this, args| {
                let n = char_node(vm, this)?;
                let offset = data_offset(vm, n, &args[..1])?.0;
                let new = split(core(vm), n, offset);
                settle(vm);
                Ok(wrap(vm, new))
            }),
            M::Get("wholeText", |vm, this, _| {
                let n = char_node(vm, this)?;
                let core = core(vm);
                let is_text = |n: &NodeId| matches!(core.doc.node(*n).data, NodeData::Text(_));
                let first = std::iter::successors(Some(n), |&n| core.doc.prev_sibling(n).filter(is_text)).last();
                let all = std::iter::successors(first, |&n| core.doc.next_sibling(n).filter(is_text));
                let s: String = all.filter_map(|n| char_data(core, n)).collect();
                string(vm, s)
            }),
            M::Get("assignedSlot", relative!(|c, n| {
                c.doc.assigned_slot(n).filter(|&s| c.doc.shadow(c.doc.root(s)).is_some_and(|s| s.open))
            })),
        ],
    },
    Def {
        class: c::COMMENT,
        ctor: Some((0, |vm, _, args| {
            let s = optional_data(vm, args)?;
            new_node(vm, NodeData::Comment(s))
        })),
        members: &[],
    },
    def(
        c::PROCESSING_INSTRUCTION,
        &[M::Get("target", |vm, this, _| {
            let n = node(vm, this)?;
            let s = node_name(core(vm), n);
            string(vm, s)
        })],
    ),
    Def {
        class: c::DOCUMENT_FRAGMENT,
        ctor: Some((0, |vm, _, _| new_node(vm, NodeData::Fragment))),
        members: PARENT_NODE,
    },
    def(c::DOCUMENT_FRAGMENT, BY_ID),
    def(c::SHADOW_ROOT, SHADOW_ROOT),
    Def {
        class: c::DOCUMENT,
        ctor: Some((0, |vm, _, _| {
            let n = new_document(core(vm), "application/xml");
            let v = construct(vm, c::DOCUMENT, n.0 as u64, None)?;
            if let Some(o) = v.as_obj() {
                set_wrapper(vm, n, o);
            }
            Ok(v)
        })),
        members: DOCUMENT,
    },
    def(c::DOCUMENT, PARENT_NODE),
    def(c::DOCUMENT, BY_NAME),
    def(c::DOCUMENT, BY_ID),
    def(c::DOM_IMPLEMENTATION, IMPLEMENTATION),
];
