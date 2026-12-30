//! Objects whose properties follow the document: node lists, token lists,
//! attributes, `dataset`, and storage.

use super::classes as c;
use super::*;
use rustium_css::tokenizer::tokenize;
use rustium_dom::Attribute;
use rustium_js::object::Prop;
use std::cell::RefCell;

/// Which nodes a collection holds.
pub(crate) enum Items {
    Children(NodeId),
    Elements(NodeId),
    /// Descendants with a tag name: qualified, and in lower case for HTML
    /// elements.
    Tag(NodeId, String, String),
    /// Namespace and local name, where `*` stands for any.
    TagNs(NodeId, Option<String>, String),
    Class(NodeId, Vec<String>),
    Name(NodeId, String),
    /// Descendants that a function accepts.
    Where(NodeId, fn(&Core, NodeId) -> bool),
    /// Computed anew for each version of the document.
    Listed(NodeId, fn(&Core, NodeId) -> Vec<NodeId>),
    Fixed(Vec<NodeId>),
}

pub(crate) struct Collection {
    pub items: Items,
    /// The nodes as of a version of the document.
    cache: RefCell<(u64, Rc<[NodeId]>)>,
}
impl HostData for Collection {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        match &self.items {
            Items::Children(n) | Items::Elements(n) | Items::Tag(n, ..) | Items::TagNs(n, ..) | Items::Class(n, _) | Items::Name(n, _)
            | Items::Where(n, _) | Items::Listed(n, _) => f(n.0),
            Items::Fixed(l) => l.iter().for_each(|n| f(n.0)),
        }
    }
}

impl Collection {
    pub fn list(&self, core: &Core) -> Rc<[NodeId]> {
        let version = core.doc.version;
        if self.cache.borrow().0 == version {
            return self.cache.borrow().1.clone();
        }
        let doc = &core.doc;
        let within = |root: NodeId, f: &dyn Fn(NodeId) -> bool| -> Vec<NodeId> {
            doc.descendants(root).filter(|&n| n != root && doc.element(n).is_some() && f(n)).collect()
        };
        let list = match &self.items {
            Items::Fixed(l) => l.clone(),
            Items::Children(p) => doc.children(*p).to_vec(),
            Items::Elements(p) => doc.children(*p).iter().copied().filter(|&n| doc.element(n).is_some()).collect(),
            Items::Tag(r, name, lower) => within(*r, &|n| {
                doc.element(n).is_some_and(|e| {
                    let want = if e.ns == Namespace::Html { lower } else { name };
                    want == "*" || (e.prefix.is_none() && e.name == *want) || (e.prefix.is_some() && e.qualified() == *want)
                })
            }),
            Items::TagNs(r, ns, name) => within(*r, &|n| {
                doc.element(n).is_some_and(|e| {
                    (name == "*" || e.name == *name)
                        && (ns.as_deref() == Some("*") || doc.namespace_uri(e.ns) == ns.as_deref().filter(|n| !n.is_empty()))
                })
            }),
            Items::Class(r, names) => {
                let quirks = core.quirks();
                let few = if let ([one], false) = (&names[..], quirks) { doc.with_class(*r, one) } else { None };
                few.unwrap_or_else(|| within(*r, &|n| {
                    let Some(class) = doc.attr(n, "class") else { return false };
                    !names.is_empty()
                        && names.iter().all(|want| {
                            class.split_ascii_whitespace().any(|k| k == want || quirks && k.eq_ignore_ascii_case(want))
                        })
                }))
            }
            Items::Name(r, name) => {
                within(*r, &|n| doc.attr(n, "name") == Some(name) && doc.element(n).is_some_and(|e| e.ns == Namespace::Html))
            }
            Items::Where(r, f) => within(*r, &|n| f(core, n)),
            Items::Listed(r, f) => f(core, *r),
        };
        let list: Rc<[NodeId]> = list.into();
        *self.cache.borrow_mut() = (version, list.clone());
        list
    }
}

pub(crate) fn new_collection(vm: &mut Vm, class: u32, items: Items) -> ObjId {
    let data = Collection { items, cache: RefCell::new((0, Rc::from([]))) };
    new_exotic(vm, class, 0, Some(Rc::new(data)))
}
pub(crate) fn node_list(vm: &mut Vm, nodes: Vec<NodeId>) -> Value {
    Value::Obj(new_collection(vm, c::NODE_LIST, Items::Fixed(nodes)))
}

/// Whether scripts gave an object a property of its own.
fn has_own(vm: &Vm, o: ObjId, key: PropKey) -> bool {
    vm.heap.shapes.find(vm.heap[o].shape, key).is_some()
}
fn listed(vm: &mut Vm, this: Value) -> Res<Rc<[NodeId]>> {
    let d: Rc<Collection> = host_data(vm, this)?;
    Ok(d.list(core(vm)))
}

/// `classList` and its like: the words of an attribute.
struct Tokens {
    node: NodeId,
    attribute: &'static str,
}
impl HostData for Tokens {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        f(self.node.0);
    }
}

pub(crate) fn token_list(vm: &mut Vm, node: NodeId, attribute: &'static str, purpose: u8) -> Value {
    same(vm, node, purpose, |vm| new_exotic(vm, c::DOM_TOKEN_LIST, 0, Some(Rc::new(Tokens { node, attribute }))))
}
fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in s.split_ascii_whitespace() {
        if !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}
fn tokens(vm: &mut Vm, this: Value) -> Res<(Rc<Tokens>, Vec<String>)> {
    let t: Rc<Tokens> = host_data(vm, this)?;
    let w = words(core(vm).doc.attr(t.node, t.attribute).unwrap_or(""));
    Ok((t, w))
}
fn set_tokens(vm: &mut Vm, t: &Tokens, w: &[String]) {
    if w.is_empty() && core(vm).doc.attr(t.node, t.attribute).is_none() {
        return;
    }
    core(vm).set_attribute(t.node, t.attribute, &w.join(" "));
    settle(vm);
}
fn check_token(vm: &mut Vm, v: Value) -> Res<String> {
    let s = vm.to_text(v)?;
    if s.is_empty() {
        return Err(failed(vm, "SyntaxError", "The token provided must not be empty."));
    }
    if s.contains(|c: char| c.is_ascii_whitespace()) {
        let m = format!("The token provided ('{s}') contains HTML space characters, which are not valid in tokens.");
        return Err(failed(vm, "InvalidCharacterError", &m));
    }
    Ok(s)
}

const TOKENS: &[M] = &[
    M::Get("length", |vm, this, _| Ok(Value::Num(tokens(vm, this)?.1.len() as f64))),
    M::Fn("item", 1, |vm, this, args| {
        let i = vm.to_uint32(arg(args, 0))? as usize;
        let w = tokens(vm, this)?.1;
        nullable_string(vm, w.into_iter().nth(i))
    }),
    M::Fn("contains", 1, |vm, this, args| {
        let s = text(vm, args, 0)?;
        Ok(Value::Bool(tokens(vm, this)?.1.contains(&s)))
    }),
    M::Fn("add", 0, |vm, this, args| {
        let new = args.iter().map(|&v| check_token(vm, v)).collect::<Res<Vec<_>>>()?;
        let (t, mut w) = tokens(vm, this)?;
        for n in new {
            if !w.contains(&n) {
                w.push(n);
            }
        }
        set_tokens(vm, &t, &w);
        Ok(Value::Undefined)
    }),
    M::Fn("remove", 0, |vm, this, args| {
        let gone = args.iter().map(|&v| check_token(vm, v)).collect::<Res<Vec<_>>>()?;
        let (t, mut w) = tokens(vm, this)?;
        w.retain(|x| !gone.contains(x));
        set_tokens(vm, &t, &w);
        Ok(Value::Undefined)
    }),
    M::Fn("toggle", 1, |vm, this, args| {
        let s = check_token(vm, arg(args, 0))?;
        let (t, mut w) = tokens(vm, this)?;
        let has = w.contains(&s);
        let want = if arg(args, 1).is_undefined() { !has } else { vm.truthy(arg(args, 1)) };
        if has != want {
            if want {
                w.push(s);
            } else {
                w.retain(|x| *x != s);
            }
            set_tokens(vm, &t, &w);
        }
        Ok(Value::Bool(want))
    }),
    M::Fn("replace", 2, |vm, this, args| {
        for &v in &args[..2] {
            if vm.to_str(v)?.is_empty() {
                return Err(failed(vm, "SyntaxError", "The token provided must not be empty."));
            }
        }
        let (a, b) = (check_token(vm, args[0])?, check_token(vm, args[1])?);
        let (t, mut w) = tokens(vm, this)?;
        let Some(i) = w.iter().position(|x| *x == a) else { return Ok(Value::Bool(false)) };
        w[i] = b;
        let w = words(&w.join(" "));
        set_tokens(vm, &t, &w);
        Ok(Value::Bool(true))
    }),
    M::Fn("supports", 1, |vm, this, args| {
        let (t, _) = tokens(vm, this)?;
        let s = text(vm, args, 0)?.to_ascii_lowercase();
        let known: &[&str] = match t.attribute {
            "rel" if core(vm).doc.element(t.node).is_some_and(|e| e.name != "link") => &["noopener", "noreferrer", "opener"],
            "rel" => &["alternate", "dns-prefetch", "icon", "manifest", "modulepreload", "next", "preconnect",
                "prefetch", "preload", "prerender", "stylesheet", "noopener", "noreferrer", "opener"],
            "blocking" => &["render"],
            "sandbox" => &["allow-forms", "allow-modals", "allow-popups", "allow-same-origin", "allow-scripts",
                "allow-top-navigation"],
            _ => return Err(vm.type_error("Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.")),
        };
        Ok(Value::Bool(known.contains(&s.as_str())))
    }),
    M::GetSet(
        "value",
        |vm, this, _| {
            let t: Rc<Tokens> = host_data(vm, this)?;
            let v = core(vm).doc.attr(t.node, t.attribute).unwrap_or("").to_string();
            string(vm, v)
        },
        |vm, this, args| {
            let t: Rc<Tokens> = host_data(vm, this)?;
            let v = text(vm, args, 0)?;
            core(vm).set_attribute(t.node, t.attribute, &v);
            settle(vm);
            Ok(Value::Undefined)
        },
    ),
    M::Fn("toString", 0, |vm, this, _| {
        let t: Rc<Tokens> = host_data(vm, this)?;
        let v = core(vm).doc.attr(t.node, t.attribute).unwrap_or("").to_string();
        string(vm, v)
    }),
];

/// An `Attr`. It shows the attribute of its element, or keeps its own value.
pub(crate) struct AttrData {
    pub owner: std::cell::Cell<Option<NodeId>>,
    pub name: Attribute,
    pub value: RefCell<String>,
}
impl HostData for AttrData {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        self.owner.get().iter().for_each(|n| f(n.0));
    }
}
/// What an object is about if it is an attribute.
pub(crate) fn attr_of(vm: &mut Vm, v: Value) -> Option<Rc<AttrData>> {
    host_object(vm, v).filter(|h| h.class == c::ATTR)?;
    host_data(vm, v).ok()
}
fn no_children(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    Err(failed(vm, "HierarchyRequestError", "This node type does not support this method."))
}

pub(crate) fn attr_object(vm: &mut Vm, owner: Option<NodeId>, a: Attribute) -> Value {
    let key = owner.map(|n| (n.0, a.ns, a.name.clone()));
    if let Some(&o) = key.as_ref().and_then(|k| js(vm).attributes.get(k)) {
        return Value::Obj(o);
    }
    let value = RefCell::new(a.value.clone());
    let data = AttrData { owner: owner.into(), name: a, value };
    let o = new_object(vm, c::ATTR, 0, Some(Rc::new(data)));
    if let Some(k) = key {
        js(vm).attributes.insert(k, o);
    }
    Value::Obj(o)
}
fn attr_value(vm: &mut Vm, d: &AttrData) -> String {
    if let Some(n) = d.owner.get() {
        let e = core(vm).doc.element(n);
        if let Some(a) = e.and_then(|e| e.attrs.iter().find(|a| a.ns == d.name.ns && a.name == d.name.name)) {
            return a.value.clone();
        }
    }
    d.value.borrow().clone()
}
fn set_attr_value(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let d: Rc<AttrData> = host_data(vm, this)?;
    // Trusted values count for nothing here.
    let mut v = text(vm, args, 0)?;
    if let Some(n) = d.owner.get() {
        let s = vm.new_str(v.as_str());
        v = super::trusted_value(vm, n, d.name.ns, &d.name.name, s)?;
    }
    *d.value.borrow_mut() = v.clone();
    if let Some(n) = d.owner.get() {
        core(vm).put_attribute(n, Attribute { value: v, ..d.name.clone() });
        settle(vm);
    }
    Ok(Value::Undefined)
}
fn get_attr_value(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let d: Rc<AttrData> = host_data(vm, this)?;
    let v = attr_value(vm, &d);
    string(vm, v)
}
/// Frees an `Attr` from its element, after the attribute was removed.
pub(crate) fn detach_attr(vm: &mut Vm, n: NodeId, a: Attribute) -> Value {
    let v = attr_object(vm, Some(n), a.clone());
    js(vm).attributes.remove(&(n.0, a.ns, a.name));
    if let Ok(d) = host_data::<AttrData>(vm, v) {
        d.owner.set(None);
        *d.value.borrow_mut() = a.value;
    }
    v
}
/// `setAttributeNode`: gives an element an `Attr`.
pub(crate) fn attach_attr(vm: &mut Vm, n: NodeId, v: Value) -> Res {
    let d: Rc<AttrData> = match host_data(vm, v) {
        Ok(d) => d,
        Err(_) => return Err(wrong_type(vm, 0, "Attr")),
    };
    {
        let v = d.value.borrow().clone();
        let s = vm.new_str(v.as_str());
        let new = super::trusted_value(vm, n, d.name.ns, &d.name.name, s)?;
        if new != v {
            *d.value.borrow_mut() = new;
        }
    }
    if d.owner.get().is_some_and(|o| o != n) {
        return Err(failed(vm, "InUseAttributeError", "The node provided is an attribute node that is already an attribute of another Element; attribute nodes must be explicitly cloned."));
    }
    if d.owner.get() == Some(n) {
        return Ok(v);
    }
    let old = core(vm).doc.element(n).and_then(|e| {
        e.attrs.iter().find(|a| a.ns == d.name.ns && a.name == d.name.name).cloned()
    });
    let old = match old {
        Some(a) => detach_attr(vm, n, a),
        None => Value::Null,
    };
    let value = d.value.borrow().clone();
    core(vm).put_attribute(n, Attribute { value, ..d.name.clone() });
    d.owner.set(Some(n));
    if let Some(o) = v.as_obj() {
        js(vm).attributes.insert((n.0, d.name.ns, d.name.name.clone()), o);
    }
    settle(vm);
    Ok(old)
}

struct Of(NodeId);
impl HostData for Of {
    fn needs(&self, f: &mut dyn FnMut(u32)) {
        f(self.0 .0);
    }
}

pub(crate) fn attributes(vm: &mut Vm, n: NodeId) -> Value {
    same(vm, n, 1, |vm| new_exotic(vm, c::NAMED_NODE_MAP, 0, Some(Rc::new(Of(n)))))
}
pub(crate) fn dataset(vm: &mut Vm, n: NodeId) -> Value {
    same(vm, n, 2, |vm| new_exotic(vm, c::DOM_STRING_MAP, 0, Some(Rc::new(Of(n)))))
}
fn of(vm: &mut Vm, this: Value) -> Res<NodeId> {
    Ok(host_data::<Of>(vm, this)?.0)
}
fn nth_attribute(vm: &mut Vm, n: NodeId, i: usize) -> Option<Value> {
    let a = core(vm).doc.element(n)?.attrs.get(i)?.clone();
    Some(attr_object(vm, Some(n), a))
}
pub(crate) fn find_attribute(core: &Core, n: NodeId, name: &str) -> Option<Attribute> {
    let e = core.doc.element(n)?;
    let lower = name.to_ascii_lowercase();
    let name = if e.ns == Namespace::Html && super::node::is_html_doc(core, n) { &lower } else { name };
    e.attrs.iter().find(|a| if a.prefix.is_some() { a.qualified() == *name } else { a.name == *name }).cloned()
}

/// `fooBar` for `data-foo-bar`.
fn data_key(attribute: &str) -> Option<String> {
    let rest = attribute.strip_prefix("data-")?;
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        match chars.peek() {
            Some(n) if ch == '-' && n.is_ascii_lowercase() => {
                out.push(n.to_ascii_uppercase());
                chars.next();
            }
            _ => out.push(ch),
        }
    }
    (!rest.contains(|c: char| c.is_ascii_uppercase())).then_some(out)
}
fn data_attribute(key: &str) -> String {
    let mut out = String::from("data-");
    for ch in key.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

/// `localStorage` or `sessionStorage`.
pub(crate) struct Area {
    pub local: bool,
}
impl HostData for Area {}

fn area(vm: &mut Vm, this: Value) -> Res<Rc<RefCell<crate::core::Storage>>> {
    let d: Rc<Area> = host_data(vm, this)?;
    Ok(core(vm).storage(d.local))
}

/// The name of a property key that is not a symbol.
fn key_name(vm: &Vm, key: PropKey) -> Option<String> {
    match key {
        PropKey::Sym(_) => None,
        k => Some(vm.key_text(k)),
    }
}

/// The element of a collection with an id or name.
fn named(core: &Core, list: &[NodeId], name: &str) -> Option<NodeId> {
    if name.is_empty() {
        return None;
    }
    list.iter().copied().find(|&n| {
        core.doc.attr(n, "id") == Some(name)
            || core.doc.element(n).is_some_and(|e| e.ns == Namespace::Html && e.attr("name") == Some(name))
    })
}

/// What `window.name` finds in the document.
pub(super) fn window_named(vm: &mut Vm, name: &str) -> Option<Value> {
    if name.is_empty() {
        return None;
    }
    let core = core(vm);
    if let Some(l) = core.doc.called(core.doc.root(core.doc.page), name) {
        let counts = |n: &NodeId| {
            let Some(e) = core.doc.element(*n) else { return false };
            e.attr("id") == Some(name) || matches!(e.name.as_str(), "embed" | "form" | "img" | "object") && core.doc.is_html(*n, &e.name)
        };
        let found: Vec<NodeId> = l.into_iter().filter(counts).collect();
        return match found[..] {
            [] => None,
            [n] => Some(wrap(vm, n)),
            _ => Some(Value::Obj(new_collection(vm, c::HTML_COLLECTION, Items::Fixed(found)))),
        };
    }
    let version = core.doc.version;
    if core.js.names.0 != version {
        let mut names: HashMap<String, Vec<NodeId>> = HashMap::default();
        for n in core.doc.descendants(core.doc.page) {
            let Some(e) = core.doc.element(n) else { continue };
            let has_name = matches!(e.name.as_str(), "embed" | "form" | "img" | "object") && core.doc.is_html(n, &e.name);
            let mut put = |v: Option<&str>| {
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    let l = names.entry(v.to_string()).or_default();
                    if !l.contains(&n) {
                        l.push(n);
                    }
                }
            };
            put(e.attr("id"));
            if has_name {
                put(e.attr("name"));
            }
        }
        core.js.names = (version, names);
    }
    let found = core.js.names.1.get(name)?.clone();
    Some(match &found[..] {
        [n] => wrap(vm, *n),
        _ => Value::Obj(new_collection(vm, c::HTML_COLLECTION, Items::Fixed(found))),
    })
}

/// Whether an element can be found as a property of its document by a name.
fn is_called(core: &Core, n: NodeId, name: &str) -> bool {
    let Some(e) = core.doc.element(n).filter(|e| e.ns == Namespace::Html) else { return false };
    let given = |a: &str| e.attr(a) == Some(name);
    match e.name.as_str() {
        "form" | "iframe" => given("name"),
        "img" => given("name") || given("id") && e.attr("name").is_some_and(|v| !v.is_empty()),
        "embed" => given("name"),
        "object" => {
            given("name") || given("id")
        }
        _ => false,
    }
}
/// What `document.name` finds.
fn document_named(vm: &mut Vm, d: NodeId, name: &str) -> Option<Value> {
    let c = core(vm);
    if name.is_empty() || name == "location" || !c.doc.may_be_called(name) {
        return None;
    }
    let list = c.doc.called(d, name).unwrap_or_else(|| c.doc.descendants(d).collect());
    let found: Vec<NodeId> = list.into_iter().filter(|&n| is_called(c, n, name)).collect();
    match found[..] {
        [] => None,
        [n] if core(vm).doc.is_html(n, "iframe") => match frames::content_window(vm, n) {
            Value::Null => Some(wrap(vm, n)),
            w => Some(w),
        },
        [n] => Some(wrap(vm, n)),
        _ => Some(Value::Obj(new_collection(vm, c::HTML_COLLECTION, Items::Fixed(found)))),
    }
}

/// The controls of a form with a name, and as properties of the form itself
/// also its images.
fn form_named(vm: &mut Vm, form: NodeId, name: &str, images: bool) -> Option<Value> {
    if name.is_empty() {
        return None;
    }
    // Every look at a property of a form comes here first, methods too.
    if !core(vm).doc.may_be_called(name) && (!images || !core(vm).past_names.contains_key(&(form, name.to_string()))) {
        return None;
    }
    let list = html::form_elements(core(vm), form);
    let doc = &core(vm).doc;
    let called = |n: &NodeId| doc.attr(*n, "id") == Some(name) || doc.attr(*n, "name") == Some(name);
    let mut found: Vec<NodeId> = list.into_iter().filter(called).collect();
    if found.is_empty() && images {
        found = doc.descendants(doc.root(form)).filter(|&n| doc.is_html(n, "img") && called(&n) && doc.form_of(n) == Some(form)).collect();
        // A form goes on knowing a control by the names it had.
        let past = core(vm).past_names.get(&(form, name.to_string())).copied();
        if let Some(n) = past.filter(|&n| found.is_empty() && core(vm).doc.form_of(n) == Some(form)) {
            return Some(wrap(vm, n));
        }
    }
    if let ([n], true) = (&found[..], images) {
        core(vm).past_names.insert((form, name.to_string()), *n);
    }
    match &found[..] {
        [] => None,
        [n] => Some(wrap(vm, *n)),
        _ => Some(Value::Obj(new_collection(vm, c::RADIO_NODE_LIST, Items::Fixed(found)))),
    }
}

/// Own properties of exotic objects.
pub(super) fn get_own(vm: &mut Vm, o: ObjId, key: PropKey) -> Res<Option<Prop>> {
    if let Some(r) = frames::home(vm, o) {
        return frames::within(vm, r, |vm| get_own(vm, o, key));
    }
    let this = Value::Obj(o);
    let Some((class, id)) = host_object(vm, this).map(|h| (h.class, h.id)) else { return Ok(None) };
    let prop = |value: Value, attrs: Attrs| Ok(Some(Prop { value, attrs }));
    if class == c::WINDOW && id < frames::NAMES {
        return frames::get_own(vm, o, key);
    }
    match class {
        c::NODE_LIST | c::RADIO_NODE_LIST | c::HTML_COLLECTION | c::HTML_OPTIONS | c::HTML_FORM_CONTROLS | c::HTML_ALL => {
            if let PropKey::Index(i) = key {
                let n = listed(vm, this)?.get(i as usize).copied();
                return match n {
                    Some(n) => {
                        let v = wrap(vm, n);
                        prop(v, E | C)
                    }
                    None => Ok(None),
                };
            }
            if class == c::NODE_LIST || class == c::RADIO_NODE_LIST || has_own(vm, o, key) {
                return Ok(None);
            }
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            // The methods win over names without a lookup in most cases.
            if matches!(name.as_str(), "length" | "item" | "namedItem") {
                return Ok(None);
            }
            if class == c::HTML_FORM_CONTROLS {
                let d: Rc<Collection> = host_data(vm, this)?;
                let Items::Listed(form, _) = &d.items else { return Ok(None) };
                return match form_named(vm, *form, &name, false) {
                    Some(v) => prop(v, C),
                    None => Ok(None),
                };
            }
            let list = listed(vm, this)?;
            match named(core(vm), &list, &name) {
                Some(n) => {
                    let v = wrap(vm, n);
                    prop(v, C)
                }
                None => Ok(None),
            }
        }
        c::DOM_TOKEN_LIST => {
            let PropKey::Index(i) = key else { return Ok(None) };
            match tokens(vm, this)?.1.into_iter().nth(i as usize) {
                Some(s) => {
                    let v = vm.new_str(s);
                    prop(v, E | C)
                }
                None => Ok(None),
            }
        }
        c::NAMED_NODE_MAP => {
            let n = of(vm, this)?;
            if let PropKey::Index(i) = key {
                return match nth_attribute(vm, n, i as usize) {
                    Some(v) => prop(v, E | C),
                    None => Ok(None),
                };
            }
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            if matches!(name.as_str(), "length" | "item" | "constructor") || name.contains("NamedItem") {
                return Ok(None);
            }
            match find_attribute(core(vm), n, &name) {
                Some(a) => {
                    let v = attr_object(vm, Some(n), a);
                    prop(v, C)
                }
                None => Ok(None),
            }
        }
        c::DOM_STRING_MAP => {
            let n = of(vm, this)?;
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            match core(vm).doc.attr(n, &data_attribute(&name)).map(str::to_string) {
                Some(v) if data_key(&data_attribute(&name)).as_ref() == Some(&name) => {
                    let v = vm.new_str(v);
                    prop(v, WEC)
                }
                _ => Ok(None),
            }
        }
        c::STORAGE => {
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            if matches!(name.as_str(), "length" | "key" | "getItem" | "setItem" | "removeItem" | "clear") {
                return Ok(None);
            }
            let v = area(vm, this)?.borrow().get(&name).map(str::to_string);
            match v {
                Some(v) => {
                    let v = vm.new_str(v);
                    prop(v, WEC)
                }
                None => Ok(None),
            }
        }
        c::WINDOW => {
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            match frames::named(vm, id, &name) {
                // What objects further up have goes first.
                Some(_) if vm.proto_of(o).is_some_and(|p| vm.has_property(p, key).unwrap_or(false)) => Ok(None),
                Some(v) => prop(v, W | C),
                None => Ok(None),
            }
        }
        c::HTML_DOCUMENT => {
            let c = core(vm);
            if let PropKey::Str(a) = key {
                if c.js.unnamed.get(&a) == Some(&c.doc.namings) {
                    return Ok(None);
                }
            }
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            if let (PropKey::Str(a), false) = (key, core(vm).doc.may_be_called(&name)) {
                let c = core(vm);
                c.js.unnamed.insert(a, c.doc.namings);
                return Ok(None);
            }
            match document_named(vm, NodeId(id as u32), &name) {
                Some(v) => prop(v, E | C),
                None => Ok(None),
            }
        }
        c::HTML_FORM => {
            let n = NodeId(id as u32);
            if let PropKey::Index(i) = key {
                let n = html::form_elements(core(vm), n).get(i as usize).copied();
                return match n {
                    Some(n) => {
                        let v = wrap(vm, n);
                        prop(v, E | C)
                    }
                    None => Ok(None),
                };
            }
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            match form_named(vm, n, &name, true) {
                Some(v) => prop(v, C),
                None => Ok(None),
            }
        }
        c::HTML_SELECT => {
            let PropKey::Index(i) = key else { return Ok(None) };
            match core(vm).doc.options(NodeId(id as u32)).get(i as usize).copied() {
                Some(n) => {
                    let v = wrap(vm, n);
                    prop(v, E | C)
                }
                None => Ok(None),
            }
        }
        _ => css::get_own(vm, o, class, key),
    }
}

pub(super) fn set(vm: &mut Vm, o: ObjId, key: PropKey, v: Value) -> Res<Option<bool>> {
    if let Some(r) = frames::home(vm, o) {
        return frames::within(vm, r, |vm| set(vm, o, key, v));
    }
    let this = Value::Obj(o);
    let Some((class, id)) = host_object(vm, this).map(|h| (h.class, h.id)) else { return Ok(None) };
    match class {
        c::WINDOW if id < frames::NAMES => frames::set(vm, o, key, v),
        c::NODE_LIST | c::RADIO_NODE_LIST | c::HTML_COLLECTION | c::HTML_FORM_CONTROLS | c::DOM_TOKEN_LIST | c::NAMED_NODE_MAP
            if matches!(key, PropKey::Index(_)) =>
        {
            Ok(Some(false))
        }
        c::HTML_COLLECTION | c::NAMED_NODE_MAP if get_own(vm, o, key)?.is_some() => Ok(Some(false)),
        c::DOM_STRING_MAP => {
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            let n = of(vm, this)?;
            let v = vm.to_text(v)?;
            if name.as_bytes().windows(2).any(|w| w[0] == b'-' && w[1].is_ascii_lowercase()) {
                let m = format!("Failed to set a named property '{name}' on 'DOMStringMap': '{name}' is not a valid property name.");
                return Err(dom_error(vm, "SyntaxError", m));
            }
            core(vm).set_attribute(n, &data_attribute(&name), &v);
            settle(vm);
            Ok(Some(true))
        }
        c::STORAGE => {
            let Some(name) = key_name(vm, key) else { return Ok(None) };
            let v = vm.to_text(v)?;
            store(vm, this, name, v)?;
            Ok(Some(true))
        }
        c::HTML_SELECT | c::HTML_OPTIONS => {
            let PropKey::Index(i) = key else { return Ok(None) };
            let select = if class == c::HTML_SELECT {
                NodeId(id as u32)
            } else {
                match &host_data::<Collection>(vm, this)?.items {
                    Items::Listed(n, _) => *n,
                    _ => return Ok(Some(false)),
                }
            };
            html::set_option(vm, select, i as usize, v)?;
            Ok(Some(true))
        }
        _ => css::set(vm, o, class, key, v),
    }
}

pub(super) fn delete(vm: &mut Vm, o: ObjId, key: PropKey) -> Res<Option<bool>> {
    if let Some(r) = frames::home(vm, o) {
        return frames::within(vm, r, |vm| delete(vm, o, key));
    }
    let this = Value::Obj(o);
    let Some((class, id)) = host_object(vm, this).map(|h| (h.class, h.id)) else { return Ok(None) };
    if class == c::WINDOW && id < frames::NAMES {
        return frames::delete(vm, o, key);
    }
    let Some(name) = key_name(vm, key) else { return Ok(None) };
    match class {
        c::DOM_STRING_MAP => {
            let n = of(vm, this)?;
            core(vm).remove_attribute(n, Namespace::Null, &data_attribute(&name));
            settle(vm);
            Ok(Some(true))
        }
        c::STORAGE => {
            unstore(vm, this, &name)?;
            Ok(Some(true))
        }
        c::NODE_LIST | c::HTML_COLLECTION | c::DOM_TOKEN_LIST | c::NAMED_NODE_MAP => {
            Ok(get_own(vm, o, key)?.map(|_| false))
        }
        _ => Ok(None),
    }
}

pub(super) fn own_keys(vm: &mut Vm, o: ObjId) -> Res<Vec<PropKey>> {
    if let Some(r) = frames::home(vm, o) {
        return frames::within(vm, r, |vm| own_keys(vm, o));
    }
    let this = Value::Obj(o);
    let Some((class, id)) = host_object(vm, this).map(|h| (h.class, h.id)) else { return Ok(Vec::new()) };
    let indices = |n: usize| (0..n as u32).map(PropKey::Index).collect::<Vec<_>>();
    Ok(match class {
        c::WINDOW if id < frames::NAMES => return frames::own_keys(vm, o),
        c::NODE_LIST | c::RADIO_NODE_LIST => indices(listed(vm, this)?.len()),
        c::HTML_COLLECTION | c::HTML_OPTIONS | c::HTML_FORM_CONTROLS => {
            let list = listed(vm, this)?;
            let mut keys = indices(list.len());
            let mut names: Vec<String> = Vec::new();
            for &n in list.iter() {
                for a in ["id", "name"] {
                    let doc = &core(vm).doc;
                    if a == "name" && !doc.element(n).is_some_and(|e| e.ns == Namespace::Html) {
                        continue;
                    }
                    let v = doc.attr(n, a).unwrap_or("").to_string();
                    if !v.is_empty() && !names.contains(&v) {
                        names.push(v);
                    }
                }
            }
            keys.extend(names.iter().map(|n| vm.heap.key(n)));
            keys
        }
        c::DOM_TOKEN_LIST => indices(tokens(vm, this)?.1.len()),
        c::NAMED_NODE_MAP => {
            let n = of(vm, this)?;
            let all: Vec<String> = core(vm).doc.element(n).map_or(Vec::new(), |e| e.attrs.iter().map(|a| a.qualified()).collect());
            let mut keys = indices(all.len());
            let lower = core(vm).doc.element(n).is_some_and(|e| e.ns == Namespace::Html) && super::node::is_html_doc(core(vm), n);
            let mut names: Vec<String> = Vec::new();
            for a in all {
                if !names.contains(&a) && !(lower && a.bytes().any(|b| b.is_ascii_uppercase())) {
                    names.push(a);
                }
            }
            keys.extend(names.iter().map(|n| vm.heap.key(n)));
            keys
        }
        c::DOM_STRING_MAP => {
            let n = of(vm, this)?;
            let names: Vec<String> =
                core(vm).doc.element(n).map_or(Vec::new(), |e| e.attrs.iter().filter_map(|a| data_key(&a.name)).collect());
            names.iter().map(|n| vm.heap.key(n)).collect()
        }
        c::STORAGE => {
            let names: Vec<String> = area(vm, this)?.borrow().items.iter().map(|x| x.0.clone()).collect();
            names.iter().map(|n| vm.heap.key(n)).collect()
        }
        c::HTML_DOCUMENT => {
            let c = core(vm);
            let mut names: Vec<String> = Vec::new();
            for n in c.doc.descendants(NodeId(id as u32)) {
                if !["form", "iframe", "img", "embed", "object"].iter().any(|k| c.doc.is_html(n, k)) {
                    continue;
                }
                for a in ["id", "name"] {
                    let v = c.doc.attr(n, a).unwrap_or("");
                    if !v.is_empty() && !names.iter().any(|n| n == v) && is_called(c, n, v) {
                        names.push(v.to_string());
                    }
                }
            }
            names.iter().map(|n| vm.heap.key(n)).collect()
        }
        c::HTML_FORM => indices(html::form_elements(core(vm), NodeId(id as u32)).len()),
        c::HTML_SELECT => indices(core(vm).doc.options(NodeId(id as u32)).len()),
        _ => css::own_keys(vm, o, class)?,
    })
}

fn store(vm: &mut Vm, this: Value, name: String, value: String) -> Res<()> {
    let a = area(vm, this)?;
    let old = a.borrow().get(&name).map(str::to_string);
    if !a.borrow_mut().set(name.clone(), value.clone()) {
        let m = format!("Failed to execute 'setItem' on 'Storage': Setting the value of '{name}' exceeded the quota.");
        return Err(dom_error(vm, "QuotaExceededError", m));
    }
    let local = host_data::<Area>(vm, this)?.local;
    core(vm).storage_changed(local, Some(name), old, Some(value));
    Ok(())
}
fn unstore(vm: &mut Vm, this: Value, name: &str) -> Res<()> {
    let a = area(vm, this)?;
    let old = a.borrow().get(name).map(str::to_string);
    a.borrow_mut().remove(name);
    let local = host_data::<Area>(vm, this)?.local;
    core(vm).storage_changed(local, Some(name.to_string()), old, None);
    Ok(())
}

fn length(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    Ok(Value::Num(listed(vm, this)?.len() as f64))
}
fn item(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let i = vm.to_uint32(arg(args, 0))? as usize;
    let n = listed(vm, this)?.get(i).copied();
    Ok(wrap_opt(vm, n))
}
fn named_item(vm: &mut Vm, this: Value, args: &[Value]) -> Res {
    let name = text(vm, args, 0)?;
    let list = listed(vm, this)?;
    let n = named(core(vm), &list, &name);
    Ok(wrap_opt(vm, n))
}

/// Gives a list-like class the iteration methods of arrays.
fn array_like(vm: &mut Vm, class: u32, all: bool) {
    let (proto, array) = (super::proto(vm, class), vm.p(P::Array));
    let values = Value::Obj(vm.p(P::ArrayValues));
    vm.put(proto, PropKey::Sym(SYM_ITERATOR), values, WC);
    if all {
        for name in ["entries", "forEach", "keys", "values"] {
            let key = vm.heap.key(name);
            if let Ok(f) = vm.get(array, key) {
                vm.put(proto, key, f, WEC);
            }
        }
    }
}

pub(super) fn install(vm: &mut Vm) {
    for class in [c::NODE_LIST, c::DOM_TOKEN_LIST] {
        array_like(vm, class, true);
    }
    for class in [c::HTML_COLLECTION, c::NAMED_NODE_MAP, c::DOM_RECT_LIST, c::CSS_STYLE_DECLARATION, c::HTML_FORM, c::HTML_SELECT, c::HTML_ALL]
    {
        array_like(vm, class, false);
    }
    // Names of elements are found behind everything else in the window.
    let events = js(vm).protos[c::EVENT_TARGET as usize];
    let window = js(vm).protos[c::WINDOW as usize];
    let names = vm.new_with(Some(events), Kind::Host(HostObject { class: c::WINDOW, id: frames::NAMES | vm.realm as u64, data: None }));
    vm.tag(names, "WindowProperties");
    vm.force_proto(window, Some(names));
}

/// Nodes in the tree of `root` that match a list of selectors.
pub(crate) fn select(vm: &mut Vm, root: NodeId, selectors: &str, first: bool) -> Res<Vec<NodeId>> {
    let list = parse_selectors(vm, selectors)?;
    let core = core(vm);
    let cx = core.match_context();
    cx.scope.set(Some(root));
    let mut out = Vec::new();
    // Ids are indexed.
    if let [s] = &list[..] {
        if let [(simple, _)] = &s.compounds[..] {
            if let [rustium_css::selector::Simple::Id(id)] = &simple[..] {
                if s.pseudo.is_none() && first && !core.quirks() {
                    let tree = core.doc.root(root);
                    let n = core.doc.by_id(tree, &id);
                    if n.is_none_or(|n| n != root && core.doc.contains(root, n)) {
                        return Ok(n.into_iter().collect());
                    }
                }
            }
        }
    }
    let missing = |s: &rustium_css::selector::Simple| matches!(s, rustium_css::selector::Simple::Id(id) if !core.doc.may_have_id(id));
    if !core.quirks() && list.iter().all(|s| s.subject().iter().any(missing)) {
        return Ok(out);
    }
    // Without pseudo-classes only the tree matters. Searches in small parts
    // are faster than remembering them.
    let lasting = !selectors.contains(':') && !core.quirks() && selectors.len() < 1000 && (root == core.doc.root(root) || !first);
    if lasting {
        if let Some(l) = core.doc.found(root, first, selectors) {
            return Ok(l);
        }
    }
    let mut looked = 0;
    // So are classes, if the last part of the selector has one.
    let class = match &list[..] {
        [s] if !core.quirks() => s.subject().iter().find_map(|s| if let rustium_css::selector::Simple::Class(c) = s { Some(c) } else { None }),
        _ => None,
    };
    let few = class.and_then(|c| core.doc.with_class(root, c));
    let all: Box<dyn Iterator<Item = NodeId>> = match few {
        Some(l) => Box::new(l.into_iter()),
        None => Box::new(core.doc.descendants(root)),
    };
    for n in all {
        if n == root || core.doc.element(n).is_none() {
            continue;
        }
        looked += 1;
        if list.iter().any(|s| s.pseudo.is_none() && s.matches(&core.doc, n, &cx)) {
            out.push(n);
            if first {
                break;
            }
        }
    }
    if lasting && looked > 16 {
        core.doc.remember(root, first, selectors, &out);
    }
    Ok(out)
}
pub(crate) fn parse_selectors(vm: &mut Vm, text: &str) -> Res<Rc<Vec<rustium_css::selector::Selector>>> {
    if text.contains("valid") || text.contains("-range") {
        core(vm).refresh_validity();
    }
    if let Some(l) = js(vm).selectors.get(text) {
        return Ok(l.clone());
    }
    let tokens = tokenize(text);
    match rustium_css::selector::parse_list(rustium_css::parser::trim(&tokens), None) {
        Some(l) => {
            let l = Rc::new(l);
            let cache = &mut js(vm).selectors;
            if cache.len() > 1000 {
                cache.clear();
            }
            cache.insert(text.to_string(), l.clone());
            Ok(l)
        }
        None => {
            let m = format!("'{text}' is not a valid selector.");
            Err(failed(vm, "SyntaxError", &m))
        }
    }
}

fn storage_arg(vm: &mut Vm, args: &[Value]) -> Res<String> {
    text(vm, args, 0)
}

pub(super) const DEFS: &[Def] = &[
    Def {
        class: c::NODE_LIST,
        ctor: None,
        members: &[M::Get("length", length), M::Fn("item", 1, item)],
    },
    Def {
        class: c::RADIO_NODE_LIST,
        ctor: None,
        members: &[M::GetSet(
            "value",
            |vm, this, _| {
                let list = listed(vm, this)?;
                let doc = &core(vm).doc;
                let on = list.iter().find(|&&n| doc.is_checked(n) && doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio")));
                let v = on.map_or("", |&n| doc.attr(n, "value").unwrap_or("on")).to_string();
                string(vm, v)
            },
            |vm, this, args| {
                let v = text(vm, args, 0)?;
                let list = listed(vm, this)?;
                let n = list.iter().copied().find(|&n| core(vm).doc.attr(n, "value").unwrap_or("on") == v);
                if let Some(n) = n {
                    html::set_checked(core(vm), n, true);
                }
                Ok(Value::Undefined)
            },
        )],
    },
    Def {
        class: c::HTML_COLLECTION,
        ctor: None,
        members: &[M::Get("length", length), M::Fn("item", 1, item), M::Fn("namedItem", 1, named_item)],
    },
    Def {
        class: c::HTML_FORM_CONTROLS,
        ctor: None,
        members: &[M::Fn("namedItem", 1, |vm, this, args| {
            let name = text(vm, args, 0)?;
            let d: Rc<Collection> = host_data(vm, this)?;
            Ok(match &d.items {
                Items::Listed(form, _) => form_named(vm, *form, &name, false).unwrap_or(Value::Null),
                _ => Value::Null,
            })
        })],
    },
    Def {
        class: c::HTML_OPTIONS,
        ctor: None,
        members: &[
            M::GetSet("length", length, |vm, this, args| {
                let d: Rc<Collection> = host_data(vm, this)?;
                let n = vm.to_uint32(arg(args, 0))? as usize;
                if let Items::Listed(select, _) = &d.items {
                    html::set_option_count(vm, *select, n);
                }
                Ok(Value::Undefined)
            }),
            M::GetSet(
                "selectedIndex",
                |vm, this, _| match &host_data::<Collection>(vm, this)?.items {
                    Items::Listed(n, _) => Ok(Value::Num(html::selected_index(core(vm), *n) as f64)),
                    _ => Ok(Value::Num(-1.0)),
                },
                |vm, this, args| {
                    let i = vm.to_int32(arg(args, 0))?;
                    if let Items::Listed(n, _) = &host_data::<Collection>(vm, this)?.items {
                        html::select_index(core(vm), *n, i);
                        crate::picker::show_selected(vm, *n);
                    }
                    Ok(Value::Undefined)
                },
            ),
            M::Fn("add", 1, |vm, this, args| match &host_data::<Collection>(vm, this)?.items {
                Items::Listed(n, _) => html::add_option(vm, *n, args),
                _ => Ok(Value::Undefined),
            }),
            M::Fn("remove", 1, |vm, this, args| {
                let i = vm.to_int32(arg(args, 0))?;
                if let Items::Listed(n, _) = &host_data::<Collection>(vm, this)?.items {
                    html::remove_option(vm, *n, i);
                }
                Ok(Value::Undefined)
            }),
        ],
    },
    Def {
        class: c::HTML_ALL,
        ctor: None,
        members: &[M::Get("length", length), M::Fn("item", 0, item), M::Fn("namedItem", 1, named_item)],
    },
    Def { class: c::DOM_TOKEN_LIST, ctor: None, members: TOKENS },
    Def {
        class: c::ATTR,
        ctor: None,
        members: &[
            M::Get("name", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                string(vm, d.name.qualified())
            }),
            M::Get("localName", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                string(vm, d.name.name.clone())
            }),
            M::Get("prefix", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                nullable_string(vm, d.name.prefix.as_ref().map(|p| p.to_string()))
            }),
            M::Get("namespaceURI", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                let ns = core(vm).doc.namespace_uri(d.name.ns).map(str::to_string);
                nullable_string(vm, ns)
            }),
            M::GetSet("value", get_attr_value, set_attr_value),
            M::GetSet("nodeValue", get_attr_value, set_attr_value),
            M::GetSet("textContent", get_attr_value, set_attr_value),
            M::Get("nodeName", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                string(vm, d.name.qualified())
            }),
            M::Get("nodeType", |_, _, _| Ok(Value::Num(2.0))),
            M::Get("ownerElement", |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                Ok(wrap_opt(vm, d.owner.get()))
            }),
            M::Get("ownerDocument", |vm, _, _| Ok({
                let d = page(vm);
                wrap(vm, d)
            })),
            M::Get("specified", |_, _, _| Ok(Value::Bool(true))),
            M::Get("isConnected", |_, _, _| Ok(Value::Bool(false))),
            M::Get("parentNode", |_, _, _| Ok(Value::Null)),
            M::Get("firstChild", |_, _, _| Ok(Value::Null)),
            // What the other members of nodes are for one that is in no tree.
            M::Get("parentElement", |_, _, _| Ok(Value::Null)),
            M::Get("lastChild", |_, _, _| Ok(Value::Null)),
            M::Get("previousSibling", |_, _, _| Ok(Value::Null)),
            M::Get("nextSibling", |_, _, _| Ok(Value::Null)),
            M::Get("childNodes", |vm, _, _| Ok(Value::Obj(new_collection(vm, c::NODE_LIST, Items::Fixed(Vec::new()))))),
            M::Get("baseURI", |vm, _, _| {
                let s = core(vm).base.to_string();
                string(vm, s)
            }),
            M::Fn("getRootNode", 0, |_, this, _| Ok(this)),
            M::Fn("hasChildNodes", 0, |_, _, _| Ok(Value::Bool(false))),
            M::Fn("normalize", 0, |_, _, _| Ok(Value::Undefined)),
            M::Fn("isSameNode", 1, |vm, this, args| Ok(Value::Bool(vm.strict_eq(arg(args, 0), this)))),
            M::Fn("contains", 1, |vm, this, args| Ok(Value::Bool(vm.strict_eq(arg(args, 0), this)))),
            M::Fn("isEqualNode", 1, |vm, this, args| {
                let a: Rc<AttrData> = host_data(vm, this)?;
                let Some(b) = attr_of(vm, arg(args, 0)) else { return Ok(Value::Bool(false)) };
                let same = a.name.ns == b.name.ns && a.name.name == b.name.name;
                Ok(Value::Bool(same && attr_value(vm, &a) == attr_value(vm, &b)))
            }),
            M::Fn("compareDocumentPosition", 1, node::compare_position),
            M::Fn("lookupPrefix", 1, |vm, this, args| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                match d.owner.get() {
                    Some(n) => {
                        let (n, f) = (wrap(vm, n), vm.heap.key("lookupPrefix"));
                        let f = vm.get_v(n, f)?;
                        vm.call(f, n, args)
                    }
                    None => Ok(Value::Null),
                }
            }),
            M::Fn("lookupNamespaceURI", 1, |vm, this, args| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                match d.owner.get() {
                    Some(n) => {
                        let (n, f) = (wrap(vm, n), vm.heap.key("lookupNamespaceURI"));
                        let f = vm.get_v(n, f)?;
                        vm.call(f, n, args)
                    }
                    None => Ok(Value::Null),
                }
            }),
            M::Fn("isDefaultNamespace", 1, |vm, this, args| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                match d.owner.get() {
                    Some(n) => {
                        let (n, f) = (wrap(vm, n), vm.heap.key("isDefaultNamespace"));
                        let f = vm.get_v(n, f)?;
                        vm.call(f, n, args)
                    }
                    None => Ok(Value::Bool(arg(args, 0).is_nullish())),
                }
            }),
            M::Fn("appendChild", 1, no_children),
            M::Fn("insertBefore", 2, no_children),
            M::Fn("replaceChild", 2, no_children),
            M::Fn("removeChild", 1, |vm, _, _| Err(failed(vm, "NotFoundError", "This node type does not support this method."))),
            M::Fn("cloneNode", 0, |vm, this, _| {
                let d: Rc<AttrData> = host_data(vm, this)?;
                let value = attr_value(vm, &d);
                Ok(attr_object(vm, None, Attribute { value, ..d.name.clone() }))
            }),
        ],
    },
    Def {
        class: c::NAMED_NODE_MAP,
        ctor: None,
        members: &[
            M::Get("length", |vm, this, _| {
                let n = of(vm, this)?;
                Ok(Value::Num(core(vm).doc.element(n).map_or(0, |e| e.attrs.len()) as f64))
            }),
            M::Fn("item", 1, |vm, this, args| {
                let i = vm.to_uint32(arg(args, 0))? as usize;
                let n = of(vm, this)?;
                Ok(nth_attribute(vm, n, i).unwrap_or(Value::Null))
            }),
            M::Fn("getNamedItem", 1, |vm, this, args| {
                let name = text(vm, args, 0)?;
                let n = of(vm, this)?;
                Ok(match find_attribute(core(vm), n, &name) {
                    Some(a) => attr_object(vm, Some(n), a),
                    None => Value::Null,
                })
            }),
            M::Fn("getNamedItemNS", 2, |vm, this, args| {
                let n = of(vm, this)?;
                node::get_attribute_node_ns(vm, n, args)
            }),
            M::Fn("setNamedItem", 1, |vm, this, args| {
                let n = of(vm, this)?;
                attach_attr(vm, n, arg(args, 0))
            }),
            M::Fn("setNamedItemNS", 1, |vm, this, args| {
                let n = of(vm, this)?;
                attach_attr(vm, n, arg(args, 0))
            }),
            M::Fn("removeNamedItemNS", 2, |vm, this, args| {
                let (uri, name) = (nullable_text(vm, args, 0)?, text(vm, args, 1)?);
                let n = of(vm, this)?;
                let core_ = core(vm);
                let same = |a: &rustium_dom::Attribute| a.name == name && core_.doc.namespace_uri(a.ns).unwrap_or("") == uri.as_deref().unwrap_or("");
                match core_.doc.element(n).and_then(|e| e.attrs.iter().find(|a| same(a)).cloned()) {
                    Some(a) => {
                        core(vm).remove_attribute(n, a.ns, &a.name);
                        let v = detach_attr(vm, n, a);
                        settle(vm);
                        Ok(v)
                    }
                    None => {
                        let m = format!("No item with name '{name}' was found.");
                        Err(failed(vm, "NotFoundError", &m))
                    }
                }
            }),
            M::Fn("removeNamedItem", 1, |vm, this, args| {
                let name = text(vm, args, 0)?;
                let n = of(vm, this)?;
                match find_attribute(core(vm), n, &name) {
                    Some(a) => {
                        core(vm).remove_attribute(n, a.ns, &a.name);
                        let v = detach_attr(vm, n, a);
                        settle(vm);
                        Ok(v)
                    }
                    None => {
                        let m = format!("No item with name '{name}' was found.");
                        Err(failed(vm, "NotFoundError", &m))
                    }
                }
            }),
        ],
    },
    Def { class: c::DOM_STRING_MAP, ctor: None, members: &[] },
    Def {
        class: c::STORAGE,
        ctor: None,
        members: &[
            M::Get("length", |vm, this, _| Ok(Value::Num(area(vm, this)?.borrow().items.len() as f64))),
            M::Fn("key", 1, |vm, this, args| {
                let i = vm.to_uint32(arg(args, 0))? as usize;
                let k = area(vm, this)?.borrow().items.get(i).map(|x| x.0.clone());
                nullable_string(vm, k)
            }),
            M::Fn("getItem", 1, |vm, this, args| {
                let k = storage_arg(vm, args)?;
                let v = area(vm, this)?.borrow().get(&k).map(str::to_string);
                nullable_string(vm, v)
            }),
            M::Fn("setItem", 2, |vm, this, args| {
                let (k, v) = (storage_arg(vm, args)?, text(vm, args, 1)?);
                store(vm, this, k, v)?;
                Ok(Value::Undefined)
            }),
            M::Fn("removeItem", 1, |vm, this, args| {
                let k = storage_arg(vm, args)?;
                unstore(vm, this, &k)?;
                Ok(Value::Undefined)
            }),
            M::Fn("clear", 0, |vm, this, _| {
                let a = area(vm, this)?;
                if !a.borrow().items.is_empty() {
                    a.borrow_mut().clear();
                    let local = host_data::<Area>(vm, this)?.local;
                    core(vm).storage_changed(local, None, None, None);
                }
                Ok(Value::Undefined)
            }),
        ],
    },
];
