//! Custom elements (HTML Standard §4.13) and the registries that define them.

use super::classes as c;
use super::*;
use std::collections::VecDeque;
use rustium_dom::quick::HashSet;

/// What scripts want to hear about.
#[derive(Clone, Copy, PartialEq)]
enum Call {
    Connected,
    Disconnected,
    Adopted,
    Attribute,
    Moved,
    Associated,
    Reset,
    Disabled,
}
const CALLS: usize = 8;

struct Definition {
    scope: u32,
    name: String,
    /// The name of the element, which differs for `extends`.
    local: String,
    ctor: ObjId,
    observed: Vec<String>,
    calls: [Value; CALLS],
    /// It must not host a shadow tree.
    no_shadow: bool,
    no_internals: bool,
    /// It takes part in forms.
    associated: bool,
    /// Elements whose constructors are running, `None` once they have a
    /// `this`.
    making: Vec<Option<NodeId>>,
}

/// A registry of definitions.
struct Scope {
    object: Value,
    /// The realm that it goes with.
    realm: u32,
    /// It belongs to a window.
    global: bool,
    names: HashMap<String, usize>,
    ctors: HashMap<ObjId, usize>,
}

/// What a custom element still has to be told.
pub(crate) enum Reaction {
    Upgrade(usize),
    Connected,
    Disconnected,
    Moved,
    Adopted(NodeId, NodeId),
    Attribute { name: String, ns: Option<String>, old: Option<String>, new: Option<String> },
    Associated(Option<NodeId>),
    Disabled(bool),
    Reset,
}

/// The registry of a node: `None` if it has none, not even that of the
/// window.
pub(crate) type Home = Option<u32>;

#[derive(Default)]
pub(crate) struct Registry {
    scopes: Vec<Scope>,
    defs: Vec<Definition>,
    /// The registries of documents with a window.
    globals: HashMap<NodeId, u32>,
    /// The registries of nodes that have another than the one of their
    /// document's window.
    homes: HashMap<NodeId, Home>,
    /// The definition of each upgraded element. Failures have none.
    elements: HashMap<NodeId, Option<usize>>,
    /// Those that have one, for `:defined`.
    pub upgraded: Rc<HashSet<NodeId>>,
    queues: HashMap<NodeId, VecDeque<Reaction>>,
    /// Elements that have a `this`, but whose constructors are not done.
    early: HashSet<NodeId>,
    /// Shadow roots that are older than their hosts' definitions.
    foreign_roots: HashSet<NodeId>,
    /// The registries that constructors are running for.
    active: HashMap<ObjId, Vec<u32>>,
    /// Elements that take part in forms, with their form and whether they are
    /// disabled.
    faces: Vec<(NodeId, Option<NodeId>, bool)>,
    /// The names that the parser has to know of, for a number of definitions.
    known: (usize, u32, Rc<HashSet<String>>),
}

impl Registry {
    /// What there is for the realms that `with` accepts.
    pub fn trace(&self, with: impl Fn(u32) -> bool, out: &mut Vec<Value>) {
        out.extend(self.scopes.iter().filter(|s| with(s.realm)).map(|s| s.object));
        for d in self.defs.iter().filter(|d| d.ctor.0 != u32::MAX && with(self.scopes[d.scope as usize].realm)) {
            out.push(Value::Obj(d.ctor));
            out.extend(d.calls);
        }
    }
    /// Forgets what went with a realm.
    pub fn forget(&mut self, realm: u32) {
        for d in self.defs.iter_mut().filter(|d| self.scopes[d.scope as usize].realm == realm) {
            self.active.remove(&d.ctor);
            (d.ctor, d.calls) = (ObjId(u32::MAX), [Value::Undefined; CALLS]);
        }
        for s in self.scopes.iter_mut().filter(|s| s.realm == realm) {
            *s = Scope { object: Value::Undefined, realm: u32::MAX, global: s.global, names: HashMap::default(), ctors: HashMap::default() };
        }
    }
    /// The elements that have something to react to.
    pub fn each_waiting(&self, f: &mut dyn FnMut(NodeId)) {
        let making = self.defs.iter().flat_map(|d| d.making.iter().flatten());
        making.chain(self.queues.keys()).for_each(|&n| f(n));
        self.faces.iter().for_each(|t| f(t.0));
    }
    /// Drops what is known about nodes that are gone.
    pub fn forget_nodes(&mut self, gone: &dyn Fn(NodeId) -> bool) {
        self.homes.retain(|n, _| !gone(*n));
        self.elements.retain(|n, _| !gone(*n));
        self.early.retain(|n| !gone(*n));
        self.foreign_roots.retain(|n| !gone(*n));
        if self.upgraded.iter().any(|n| gone(*n)) {
            Rc::make_mut(&mut self.upgraded).retain(|n| !gone(*n));
        }
    }
    /// Whether anything is defined at all.
    pub fn is_used(&self) -> bool {
        !self.defs.is_empty() || !self.homes.is_empty()
    }
    /// The definition of an element that has one.
    fn of(&self, n: NodeId) -> Option<&Definition> {
        self.elements.get(&n).copied().flatten().map(|i| &self.defs[i])
    }
    /// The definition that a registry has for an element.
    fn look_up(&self, scope: Home, e: &rustium_dom::Element) -> Option<usize> {
        if e.ns != Namespace::Html {
            return None;
        }
        let names = &self.scopes[scope? as usize].names;
        let fits = |n: &str| names.get(n).copied().filter(|&i| self.defs[i].local == e.name);
        fits(&e.name).or_else(|| fits(e.is.as_deref()?))
    }
    fn defined(&mut self, n: NodeId, i: usize) {
        self.elements.insert(n, Some(i));
        Rc::make_mut(&mut self.upgraded).insert(n);
    }
    /// The names whose elements the parser has to leave to their
    /// constructors.
    pub fn parsed_names(&mut self, document: NodeId) -> Rc<HashSet<String>> {
        let scope = match self.homes.get(&document) {
            Some(h) => *h,
            None => self.globals.get(&document).copied(),
        };
        let scope = scope.unwrap_or(u32::MAX);
        if (self.known.0, self.known.1) != (self.defs.len(), scope) {
            let names = self.scopes.get(scope as usize).map(|s| s.names.keys().cloned().collect()).unwrap_or_default();
            self.known = (self.defs.len(), scope, Rc::new(names));
        }
        self.known.2.clone()
    }
    /// The names of all elements that have been defined.
    pub fn all_names(&self) -> Rc<HashSet<String>> {
        Rc::new(self.scopes.iter().flat_map(|s| s.names.keys().cloned()).collect())
    }
    /// Whether the next that an element hears is that it is gone.
    pub fn is_leaving(&self, n: NodeId) -> bool {
        matches!(self.queues.get(&n).and_then(|q| q.front()), Some(Reaction::Disconnected))
    }
}

impl Core {
    /// The document of a node, unless nobody has said.
    pub(crate) fn document_of(&self, n: NodeId) -> Option<NodeId> {
        let known = !matches!(self.doc.node(n).data, NodeData::Fragment) || self.owners.contains_key(&n) || self.doc.inert.contains(&n);
        known.then(|| node::doc_of(self, n))
    }
    /// The registry of an element, shadow root or document.
    fn registry_of(&self, n: NodeId) -> Home {
        let c = &self.js.custom;
        if let Some(h) = c.homes.get(&n) {
            return *h;
        }
        if self.doc.inert.contains(&self.doc.composed_root(n)) {
            return None;
        }
        c.globals.get(&node::doc_of(self, n)).copied()
    }
    /// The definition for an element that has not been upgraded yet.
    fn definition(&self, n: NodeId) -> Option<usize> {
        let c = &self.js.custom;
        let e = self.doc.element(n).filter(|e| e.is.is_some() || e.name.contains('-'))?;
        if c.defs.is_empty() || c.elements.contains_key(&n) {
            return None;
        }
        c.look_up(self.registry_of(n), e)
    }
    fn enqueue(&mut self, n: NodeId, r: Reaction) {
        self.js.custom.queues.entry(n).or_default().push_back(r);
        self.after.push_back(After::React(n));
    }
    fn has_call(&self, n: NodeId, call: Call) -> bool {
        self.js.custom.of(n).is_some_and(|d| !d.calls[call as usize].is_undefined())
    }
    /// Enqueues something if the element has a callback for it.
    fn tell(&mut self, n: NodeId, call: Call, r: Reaction) {
        if self.has_call(n, call) {
            self.enqueue(n, r);
        }
    }
    /// Has an element upgraded if there is a definition for it.
    pub(crate) fn try_upgrade(&mut self, n: NodeId) {
        if let Some(i) = self.definition(n) {
            let waits = self.js.custom.queues.get(&n).is_some_and(|q| q.iter().any(|r| matches!(r, Reaction::Upgrade(_))));
            if !waits {
                self.enqueue(n, Reaction::Upgrade(i));
            }
        }
    }

    /// Nodes are in a new place, and maybe in another document.
    pub(crate) fn custom_inserted(&mut self, parent: NodeId, nodes: &[NodeId], moved: Option<(NodeId, NodeId)>) {
        if !self.js.custom.is_used() || !self.scripting {
            return;
        }
        if let Some((from, to)) = moved {
            self.rehome(nodes, from, to);
        }
        let connected = self.doc.is_connected(parent);
        let quiet = !connected && moved.is_none();
        for &n in nodes.iter().filter(|_| !quiet) {
            for d in self.everything_in(n) {
                let Some(e) = self.doc.element(d).filter(|e| e.is.is_some() || e.name.contains('-')) else { continue };
                if e.ns != Namespace::Html {
                    continue;
                }
                if self.js.custom.of(d).is_some() {
                    if let Some((from, to)) = moved {
                        self.tell(d, Call::Adopted, Reaction::Adopted(from, to));
                    }
                    if !connected {
                        continue;
                    }
                    if self.moving && self.has_call(d, Call::Moved) {
                        self.enqueue(d, Reaction::Moved);
                    } else {
                        self.tell(d, Call::Connected, Reaction::Connected);
                    }
                } else if connected {
                    self.try_upgrade(d);
                }
            }
        }
        self.check_faces();
    }
    /// `adoptNode`: a node without a parent has another document.
    pub(crate) fn custom_adopted(&mut self, n: NodeId, from: NodeId, to: NodeId) {
        self.rehome(&[n], from, to);
        for d in self.everything_in(n) {
            self.tell(d, Call::Adopted, Reaction::Adopted(from, to));
        }
    }
    pub(crate) fn custom_removed(&mut self, node: NodeId, connected: bool) {
        if !self.js.custom.is_used() || !self.scripting {
            return;
        }
        if connected {
            for d in self.everything_in(node) {
                if !(self.moving && self.has_call(d, Call::Moved)) {
                    self.tell(d, Call::Disconnected, Reaction::Disconnected);
                }
            }
        }
        if !self.moving {
            self.check_faces();
        }
    }
    pub(crate) fn custom_attribute(&mut self, n: NodeId, name: &str, ns: Option<String>, old: Option<&str>, new: Option<&str>) {
        if self.js.custom.defs.is_empty() || !self.scripting {
            return;
        }
        if self.js.custom.of(n).is_some_and(|d| d.observed.iter().any(|o| o == name)) {
            let (old, new) = (old.map(str::to_string), new.map(str::to_string));
            self.tell(n, Call::Attribute, Reaction::Attribute { name: name.into(), ns, old, new });
        }
        if matches!(name, "form" | "id" | "disabled") {
            self.check_faces();
        }
    }

    /// The registries of nodes that went to another document.
    fn rehome(&mut self, nodes: &[NodeId], from: NodeId, to: NodeId) {
        if self.js.custom.homes.is_empty() {
            return;
        }
        let old = self.js.custom.globals.get(&from).copied();
        let new = self.js.custom.globals.get(&to).copied();
        let is_global = |c: &Registry, h: Home| h.is_some_and(|s| c.scopes[s as usize].global);
        for &top in nodes {
            for n in self.everything_in(top) {
                let c = &self.js.custom;
                let home = c.homes.get(&n).copied().unwrap_or(old);
                if home.is_some() && !is_global(c, home) {
                    continue;
                }
                let to = match home {
                    None if self.doc.shadow(n).is_some_and(|s| s.no_registry) => None,
                    None if n != top => {
                        let above = self.doc.composed_parent(n).and_then(|p| c.homes.get(&p).copied().unwrap_or(new));
                        above.filter(|&s| c.scopes[s as usize].global)
                    }
                    _ => new,
                };
                let homes = &mut self.js.custom.homes;
                if to == new {
                    homes.remove(&n);
                } else {
                    homes.insert(n, to);
                }
            }
        }
    }
    /// Gives a node that the parser made the registry that the markup asks
    /// for.
    pub(crate) fn home_parsed(&mut self, n: NodeId) {
        let none = match &self.doc.node(n).data {
            NodeData::Element(e) => e.attr("customelementregistry").is_some(),
            NodeData::Shadow(s) => s.no_registry,
            _ => return,
        };
        if none {
            self.js.custom.homes.insert(n, None);
        } else if !self.js.custom.homes.is_empty() && self.doc.shadow(n).is_none() {
            if let Some(h) = self.doc.composed_parent(n).and_then(|p| self.js.custom.homes.get(&p)).copied() {
                self.js.custom.homes.insert(n, h);
            }
        }
    }
    /// The same for what was parsed in a context.
    pub(crate) fn home_fragment(&mut self, context: NodeId, nodes: &[NodeId], html: &str) {
        let home = self.js.custom.homes.get(&context).copied();
        if home.is_none() && !html.to_ascii_lowercase().contains("customelementregistry") {
            return;
        }
        for &top in nodes {
            for n in self.everything_in(top) {
                if let Some(h) = home.filter(|_| n == top && self.doc.element(n).is_some()) {
                    self.js.custom.homes.insert(n, h);
                }
                self.home_parsed(n);
            }
        }
    }

    /// Tells the custom elements in forms what has changed for them.
    fn check_faces(&mut self) {
        for i in 0..self.js.custom.faces.len() {
            let (n, form, disabled) = self.js.custom.faces[i];
            let now = (self.doc.form_of(n), rustium_css::selector::is_disabled(&self.doc, n));
            self.js.custom.faces[i] = (n, now.0, now.1);
            if now.0 != form {
                self.tell(n, Call::Associated, Reaction::Associated(now.0));
            }
            if now.1 != disabled {
                self.tell(n, Call::Disabled, Reaction::Disabled(now.1));
            }
        }
    }
    /// Tells a custom element that its form is reset. Returns whether it
    /// takes part in forms at all.
    pub(crate) fn reset_face(&mut self, n: NodeId) -> bool {
        let is = self.js.custom.of(n).is_some_and(|d| d.associated);
        if is {
            self.tell(n, Call::Reset, Reaction::Reset);
        }
        is
    }
}

/// Whether the definition for an element forbids shadow trees.
pub(super) fn lacks_shadow(vm: &mut Vm, n: NodeId) -> bool {
    let core = core(vm);
    let r = &core.js.custom;
    let i = match r.elements.get(&n) {
        Some(i) => *i,
        None => core.doc.element(n).and_then(|e| r.look_up(core.registry_of(n), e)),
    };
    i.is_some_and(|i| r.defs[i].no_shadow)
}

/// `newRegistry(object, global)`: its number.
fn new_registry(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let global = matches!(arg(args, 1), Value::Bool(true));
    let (page, realm) = (page(vm), vm.realm);
    let r = &mut js(vm).custom;
    let i = r.scopes.len() as u32;
    r.scopes.push(Scope { object: arg(args, 0), realm, global, names: HashMap::default(), ctors: HashMap::default() });
    if global {
        r.globals.insert(page, i);
    }
    Ok(Value::Num(i as f64))
}
/// The number of a registry object.
fn registry_arg(vm: &mut Vm, v: Value) -> Res<u32> {
    let i = js(vm).custom.scopes.iter().position(|s| v.as_obj().is_some() && s.object.as_obj() == v.as_obj());
    i.map(|i| i as u32).ok_or_else(|| vm.type_error("Failed to convert value to 'CustomElementRegistry'."))
}
/// The registry that a member of some options names, if there is one. Those of
/// windows can only be used in their own document.
pub(super) fn registry_option(vm: &mut Vm, options: Value, document: NodeId) -> Res<Option<Home>> {
    if options.as_obj().is_none() {
        return Ok(None);
    }
    let s = match member(vm, options, "customElementRegistry")? {
        Value::Undefined => return Ok(None),
        Value::Null => return Ok(Some(None)),
        v => registry_arg(vm, v)?,
    };
    let r = &js(vm).custom;
    if r.scopes[s as usize].global && r.globals.get(&document) != Some(&s) {
        return Err(failed(vm, "NotSupportedError", "The global registry of another document cannot be used."));
    }
    Ok(Some(Some(s)))
}
/// The registry of a document.
pub(super) fn home_of(core: &Core, document: NodeId) -> Home {
    core.registry_of(document)
}
/// Notes the registry of a new node.
pub(super) fn set_home(core: &mut Core, n: NodeId, document: NodeId, registry: Option<Home>) {
    let custom = &mut core.js.custom;
    let usual = custom.globals.get(&document).copied();
    let home = registry.or_else(|| custom.homes.get(&document).copied()).unwrap_or(usual);
    if home != usual {
        custom.homes.insert(n, home);
    }
}
pub(super) fn custom_element_registry(vm: &mut Vm, this: Value, _: &[Value]) -> Res {
    let n = node(vm, this)?;
    let core = core(vm);
    let s = core.registry_of(n);
    Ok(s.map_or(Value::Null, |s| core.js.custom.scopes[s as usize].object))
}

/// `defineElement(registry, name, local, constructor, observed, callbacks,
/// noShadow, noInternals, formAssociated)`.
fn define_element(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let scope = number(vm, args, 0)? as u32;
    let (name, local) = (text(vm, args, 1)?, text(vm, args, 2)?);
    let Some(ctor) = arg(args, 3).as_obj() else { return Ok(Value::Undefined) };
    let mut observed = Vec::new();
    for v in vm.array_like(arg(args, 4))? {
        observed.push(vm.to_text(v)?);
    }
    let mut calls = [Value::Undefined; CALLS];
    for (i, v) in vm.array_like(arg(args, 5))?.into_iter().take(CALLS).enumerate() {
        calls[i] = v;
    }
    let yes = |i| matches!(arg(args, i), Value::Bool(true));
    let d = Definition {
        scope,
        name: name.clone(),
        local,
        ctor,
        observed,
        calls,
        no_shadow: yes(6),
        no_internals: yes(7),
        associated: yes(8),
        making: Vec::new(),
    };
    let r = &mut js(vm).custom;
    let i = r.defs.len();
    let s = &mut r.scopes[scope as usize];
    s.names.insert(name, i);
    s.ctors.insert(ctor, i);
    let global = s.global;
    r.defs.push(d);
    let core = core(vm);
    let mut at: Vec<NodeId> = Vec::new();
    if global {
        at.extend(core.js.custom.globals.iter().filter(|g| *g.1 == scope).map(|g| *g.0));
    } else {
        for (&n, _) in core.js.custom.homes.iter().filter(|h| *h.1 == Some(scope)) {
            let root = core.doc.composed_root(n);
            if matches!(core.doc.node(root).data, NodeData::Document) && !at.contains(&root) {
                at.push(root);
            }
        }
    }
    for d in at {
        for n in core.everything_in(d) {
            if core.definition(n) == Some(i) {
                core.try_upgrade(n);
            }
        }
    }
    settle(vm);
    Ok(Value::Undefined)
}

/// The constructor of `HTMLElement` and all classes below it.
pub(super) fn construct(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    let class = match vm.captured(0) {
        Value::Num(n) => n as u32,
        _ => c::HTML_ELEMENT,
    };
    let Some(target) = vm.new_target.as_obj() else {
        return Err(vm.type_error("Failed to construct 'HTMLElement': Please use the 'new' operator, this DOM object constructor cannot be called as a function."));
    };
    if js(vm).ctors.contains(&target) {
        return Err(vm.type_error("Illegal constructor"));
    }
    let page = page(vm);
    let r = &js(vm).custom;
    let scope = r.active.get(&target).and_then(|a| a.last()).or_else(|| r.globals.get(&page));
    let Some(&i) = scope.and_then(|&s| r.scopes[s as usize].ctors.get(&target)) else {
        return Err(vm.type_error("Illegal constructor"));
    };
    let (scope, name, local) = (r.defs[i].scope, r.defs[i].name.clone(), r.defs[i].local.clone());
    let wanted = if name == local { c::HTML_ELEMENT } else { c::html_class(&local) };
    if class != wanted {
        return Err(vm.type_error("Illegal constructor: localName does not match the HTML element interface"));
    }
    let key = vm.heap.key("prototype");
    let proto = match vm.get(target, key)? {
        Value::Obj(p) => p,
        _ => {
            let realm = vm.realm_of_function(target);
            frames::within(vm, realm, |vm| super::proto(vm, class))
        }
    };
    let n = match js(vm).custom.defs[i].making.last_mut() {
        Some(m) => match m.take() {
            Some(n) => {
                js(vm).custom.early.insert(n);
                n
            }
            None => return Err(vm.type_error("This instance is already constructed")),
        },
        None => {
            let core = core(vm);
            let n = core.doc.create_element(Namespace::Html, &local, Vec::new());
            if name != local {
                if let Some(e) = core.doc.element_mut(n) {
                    e.is = Some(name.into());
                }
            }
            node::own(core, n, page);
            set_home(core, n, page, Some(Some(scope)));
            made(core, n, i);
            n
        }
    };
    let o = wrap(vm, n);
    if let Some(o) = o.as_obj() {
        vm.force_proto(o, Some(proto));
    }
    Ok(o)
}
/// An element has its definition now.
fn made(core: &mut Core, n: NodeId, i: usize) {
    core.js.custom.defined(n, i);
    if core.js.custom.defs[i].associated && !core.js.custom.faces.iter().any(|f| f.0 == n) {
        if let Some(e) = core.doc.element_mut(n) {
            e.state.flags |= crate::validity::ASSOCIATED;
        }
        let now = (core.doc.form_of(n), rustium_css::selector::is_disabled(&core.doc, n));
        core.js.custom.faces.push((n, now.0, now.1));
        core.touch_feature(n, rustium_css::Feature::State);
    }
}

/// Runs the constructor of a definition.
fn run(vm: &mut Vm, i: usize) -> Res<ObjId> {
    let d = &js(vm).custom.defs[i];
    let (ctor, scope) = (d.ctor, d.scope);
    js(vm).custom.active.entry(ctor).or_default().push(scope);
    let made = vm.construct(ctor, &[], ctor);
    let active = &mut js(vm).custom.active;
    if let Some(a) = active.get_mut(&ctor) {
        a.pop();
    }
    active.retain(|_, a| !a.is_empty());
    made
}

/// Turns an element into a custom element.
fn upgrade(vm: &mut Vm, n: NodeId, i: usize) {
    if js(vm).custom.elements.contains_key(&n) {
        return;
    }
    let mark = vm.mark();
    let this = wrap(vm, n);
    let core_ = core(vm);
    core_.js.custom.elements.insert(n, None);
    let attrs = core_.doc.element(n).map_or(Vec::new(), |e| e.attrs.clone());
    let has_shadow = core_.doc.element(n).is_some_and(|e| e.shadow.is_some());
    let connected = core_.doc.is_connected(n);
    let d = &mut core_.js.custom.defs[i];
    d.making.push(Some(n));
    let mut first = VecDeque::new();
    if !d.calls[Call::Attribute as usize].is_undefined() {
        for a in attrs.into_iter().filter(|a| d.observed.contains(&a.name)) {
            let ns = core_.doc.namespace_uri(a.ns).map(str::to_string);
            first.push_back(Reaction::Attribute { name: a.name, ns, old: None, new: Some(a.value) });
        }
    }
    if connected && !d.calls[Call::Connected as usize].is_undefined() {
        first.push_back(Reaction::Connected);
    }
    core_.js.custom.queues.entry(n).or_default().extend(first);
    let result = if has_shadow && js(vm).custom.defs[i].no_shadow {
        Err(failed(vm, "NotSupportedError", "The element already has a shadow root, though its definition disables them."))
    } else {
        run(vm, i)
    };
    js(vm).custom.defs[i].making.pop();
    js(vm).custom.early.remove(&n);
    let result = result.and_then(|o| {
        if this.as_obj() == Some(o) {
            return Ok(());
        }
        Err(vm.type_error("The custom element constructor returned a different element"))
    });
    match result {
        Ok(()) => {
            let core_ = core(vm);
            made(core_, n, i);
            core_.touch_feature(n, rustium_css::Feature::Defined);
            if let Some(&(_, form, disabled)) = core_.js.custom.faces.iter().find(|f| f.0 == n) {
                if form.is_some() {
                    core_.tell(n, Call::Associated, Reaction::Associated(form));
                }
                if disabled {
                    core_.tell(n, Call::Disabled, Reaction::Disabled(true));
                }
            }
        }
        Err(e) => {
            js(vm).custom.queues.remove(&n);
            let ctor = js(vm).custom.defs[i].ctor;
            report_for(vm, ctor, e);
        }
    }
    vm.release(mark);
    checkpoint(vm);
}
/// Reports an error in the window that a function belongs to.
fn report_for(vm: &mut Vm, f: ObjId, e: Value) {
    let realm = vm.realm_of_function(f);
    if realm == vm.realm {
        report(vm, e);
    } else {
        frames::within(vm, realm, |vm| report(vm, e));
    }
}

/// Lets a custom element react to all that has happened to it.
pub(super) fn react(vm: &mut Vm, n: NodeId) {
    while let Some(r) = js(vm).custom.queues.get_mut(&n).and_then(|q| q.pop_front()) {
        let mark = vm.mark();
        let (call, args) = match r {
            Reaction::Upgrade(i) => {
                upgrade(vm, n, i);
                vm.release(mark);
                continue;
            }
            Reaction::Connected => (Call::Connected, vec![]),
            Reaction::Disconnected => (Call::Disconnected, vec![]),
            Reaction::Moved => (Call::Moved, vec![]),
            Reaction::Reset => (Call::Reset, vec![]),
            Reaction::Adopted(a, b) => (Call::Adopted, vec![wrap(vm, a), wrap(vm, b)]),
            Reaction::Associated(f) => (Call::Associated, vec![wrap_opt(vm, f)]),
            Reaction::Disabled(d) => (Call::Disabled, vec![Value::Bool(d)]),
            Reaction::Attribute { name, ns, old, new } => {
                let mut args = vec![vm.new_str(name)];
                for v in [old, new, ns] {
                    let v = v.map_or(Value::Null, |v| vm.new_str(v));
                    args.push(v);
                }
                (Call::Attribute, args)
            }
        };
        let f = js(vm).custom.of(n).map(|d| d.calls[call as usize]).and_then(|f| f.as_obj());
        if let Some(f) = f {
            let this = wrap(vm, n);
            if let Err(e) = vm.call(Value::Obj(f), this, &args) {
                js(vm).thrown += 1;
                report_for(vm, f, e);
            }
        }
        vm.release(mark);
        checkpoint(vm);
    }
    js(vm).custom.queues.remove(&n);
}

/// Makes an element, and runs its constructor at once if there is one.
pub(super) fn create(vm: &mut Vm, document: NodeId, name: &str, prefix: Option<Rc<str>>, is: Option<String>, registry: Option<Home>) -> Res {
    let core = core(vm);
    let n = core.doc.create_element(Namespace::Html, name, Vec::new());
    node::own(core, n, document);
    set_home(core, n, document, registry);
    if let Some(e) = core.doc.element_mut(n) {
        e.is = is.map(|i| i.into());
        e.prefix = prefix;
    }
    let n = create_as(vm, document, n);
    Ok(wrap(vm, n))
}
/// Runs the constructor for a new element. The result can be another one.
fn create_as(vm: &mut Vm, document: NodeId, n: NodeId) -> NodeId {
    let Some(i) = core(vm).definition(n) else { return n };
    let d = &js(vm).custom.defs[i];
    if d.name != d.local {
        upgrade(vm, n, i);
        react(vm, n);
        return n;
    }
    let (ctor, scope) = (d.ctor, d.scope);
    let result = run(vm, i);
    checkpoint(vm);
    let result = result.and_then(|o| check_made(vm, document, n, Value::Obj(o)));
    match result {
        Ok(m) => {
            let core = core(vm);
            let prefix = core.doc.element(n).and_then(|e| e.prefix.clone());
            if let Some(e) = core.doc.element_mut(m) {
                e.prefix = prefix;
                e.is = None;
            }
            set_home(core, m, document, Some(Some(scope)));
            let o = wrap(vm, m);
            vm.keep(o);
            m
        }
        Err(e) => {
            report_for(vm, ctor, e);
            js(vm).custom.elements.insert(n, None);
            let o = wrap(vm, n);
            let proto = super::proto(vm, c::HTML_UNKNOWN);
            if let Some(o) = o.as_obj() {
                vm.force_proto(o, Some(proto));
            }
            n
        }
    }
}
/// Checks what a constructor has returned instead of the element `n`.
fn check_made(vm: &mut Vm, document: NodeId, n: NodeId, v: Value) -> Res<NodeId> {
    let Some(m) = as_node(vm, v).filter(|&m| core(vm).doc.element(m).is_some_and(|e| e.ns == Namespace::Html)) else {
        return Err(vm.type_error("The result must implement HTMLElement interface"));
    };
    let core = core(vm);
    let doc = &core.doc;
    let (Some(e), Some(old)) = (doc.element(m), doc.element(n)) else { return Ok(m) };
    let wrong = if !e.attrs.is_empty() {
        "The result must not have attributes"
    } else if !doc.children(m).is_empty() {
        "The result must not have children"
    } else if doc.parent(m).is_some() {
        "The result must not have a parent"
    } else if e.name != old.name {
        "The result must have the same localName"
    } else if node::doc_of(core, m) != document {
        "The result must be in the same document"
    } else {
        return Ok(m);
    };
    Err(failed(vm, "NotSupportedError", wrong))
}

/// The parser has made a custom element: runs its constructor before it goes
/// into the document and gets its attributes.
pub(crate) fn parsed(vm: &mut Vm, n: NodeId) {
    let core_ = core(vm);
    if core_.definition(n).is_none() {
        return;
    }
    let attrs = core_.doc.element(n).map_or(Vec::new(), |e| e.attrs.clone());
    let nonce = core_.doc.element(n).and_then(|e| e.state.nonce.clone());
    let form = core_.doc.loose.iter().find(|l| l.0 == n).map(|l| l.1);
    let place = core_.doc.parent(n).map(|p| (p, core_.doc.next_sibling(n)));
    core_.doc.detach(n);
    if let Some(e) = core_.doc.element_mut(n) {
        e.attrs.clear();
        e.rename();
    }
    let page = page(vm);
    node::own(core(vm), n, page);
    js(vm).scripts.constructing += 1;
    checkpoint(vm);
    let mark = vm.mark();
    let m = create_as(vm, page, n);
    let core_ = core(vm);
    if m != n {
        core_.replace_parsed(n, m);
    }
    for a in attrs {
        core_.put_attribute(m, a);
    }
    // It was hidden before.
    if let Some(e) = core_.doc.element_mut(m).filter(|_| nonce.is_some()) {
        e.state.nonce = nonce;
    }
    core_.doc.version += 1;
    settle(vm);
    js(vm).scripts.constructing -= 1;
    let core_ = core(vm);
    // It may have put the place where it belongs into itself.
    let inside = |p| std::iter::successors(Some(p), |&p| core_.doc.composed_parent(p)).any(|p| p == m);
    if let Some((p, before)) = place.filter(|&(p, _)| core_.doc.parent(m).is_none() && !inside(p)) {
        let before = before.filter(|&b| core_.doc.parent(b) == Some(p));
        core_.doc.insert(p, m, before);
        if let Some(f) = form.filter(|&f| core_.doc.root(f) == core_.doc.root(m)) {
            core_.doc.loose.push((m, f));
        }
        core_.record_parsed(m);
        core_.custom_inserted(p, &[m], None);
        if core_.in_page(p) {
            core_.touch_children(p, &[m], false);
            core_.arrived(m);
        }
        settle(vm);
    }
    vm.release(mark);
}

/// `customElements.upgrade()`.
fn upgrade_tree(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let root = node_arg(vm, args, 0)?;
    let core = core(vm);
    for n in core.everything_in(root) {
        core.try_upgrade(n);
    }
    settle(vm);
    Ok(Value::Undefined)
}
/// Has new elements upgraded that did not come from `createElement`.
pub(super) fn upgrade_new(core: &mut Core, nodes: &[NodeId]) {
    if core.js.custom.defs.is_empty() || !core.scripting {
        return;
    }
    for &top in nodes {
        for n in core.everything_in(top) {
            core.try_upgrade(n);
        }
    }
}
/// Notes the nodes whose markup has to say that they have a registry of their
/// own, or none.
pub(super) fn mark_homes(core: &mut Core) {
    core.doc.marked.clear();
    let c = &core.js.custom;
    let marked: Vec<NodeId> = c.homes.keys().copied().filter(|&n| core.doc.shadow(n).is_some()).filter(|&n| {
        let d = node::doc_of(core, n);
        let usual = core.registry_of(d);
        core.registry_of(n) != usual || usual.is_some_and(|s| !c.scopes[s as usize].global)
    }).collect();
    core.doc.marked.extend(marked);
}
/// Keeps the registry of an element for its copy, or gives it one if it had
/// none.
pub(super) fn copy_home(core: &mut Core, from: NodeId, to: NodeId, fallback: Option<Home>) {
    let home = core.js.custom.homes.get(&from).copied();
    match fallback {
        Some(h) if core.registry_of(from).is_none() => set_home(core, to, node::doc_of(core, to), Some(h)),
        _ => {
            if let Some(h) = home {
                core.js.custom.homes.insert(to, h);
            }
        }
    }
}

/// `registryInitialize(registry, root)`.
fn initialize(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let scope = number(vm, args, 0)? as u32;
    let root = node_arg(vm, args, 1)?;
    let core_ = core(vm);
    let document = node::doc_of(core_, root);
    let global = core_.js.custom.scopes[scope as usize].global;
    let is_document = matches!(core_.doc.node(root).data, NodeData::Document);
    if global && (is_document || core_.js.custom.globals.get(&document) != Some(&scope)) {
        return Err(failed(vm, "NotSupportedError", "The registry is not scoped."));
    }
    if core_.registry_of(root).is_none() && (is_document || core_.doc.shadow(root).is_some()) {
        core_.js.custom.homes.insert(root, Some(scope));
    }
    let all: Vec<NodeId> = core_.doc.descendants(root).filter(|&n| core_.doc.element(n).is_some()).collect();
    for n in all {
        if core_.registry_of(n).is_none() {
            core_.js.custom.homes.insert(n, Some(scope));
        }
        if core_.registry_of(n) == Some(scope) {
            core_.try_upgrade(n);
        }
    }
    settle(vm);
    Ok(Value::Undefined)
}

/// What the definition of an element says about its internals: 0 if it has
/// none, 1 if they are disabled, 2 otherwise, and 3 if it takes part in forms.
fn internals_of(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let core = core(vm);
    let r = &core.js.custom;
    let i = core.doc.element(n).filter(|e| e.is.is_none()).and_then(|e| {
        let early = || r.look_up(core.registry_of(n), e).filter(|_| r.early.contains(&n));
        r.elements.get(&n).copied().flatten().or_else(early)
    });
    Ok(Value::Num(match i.map(|i| &r.defs[i]) {
        None => 0.0,
        Some(d) if d.no_internals => 1.0,
        Some(d) => 2.0 + d.associated as u8 as f64,
    }))
}

/// Whether an ARIA attribute of `n` may refer to `x`: it is in the same tree
/// or one around it.
fn aria_scope(core: &Core, n: NodeId, x: NodeId) -> bool {
    let to = core.doc.root(x);
    let mut at = core.doc.root(n);
    loop {
        if at == to {
            return true;
        }
        match core.doc.shadow(at) {
            Some(s) => at = core.doc.root(s.host),
            None => return false,
        }
    }
}
/// Notes a new shadow root, which only the internals of custom elements may
/// tell of.
pub(super) fn attached_shadow(core: &mut Core, host: NodeId, root: NodeId) {
    let c = &mut core.js.custom;
    if c.of(host).is_none() && !c.early.contains(&host) {
        c.foreign_roots.insert(root);
    }
}

const NATIVES: &[M] = &[
    M::Fn("isFace", 1, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let core = core(vm);
        let c = &core.js.custom;
        Ok(Value::Bool(core.doc.element(n).is_some_and(|e| {
            html::is_face(e) || c.early.contains(&n) && c.look_up(core.registry_of(n), e).is_some_and(|i| c.defs[i].associated)
        })))
    }),
    // The elements whose values a form may send, in tree order.
    M::Fn("formControls", 1, |vm, _, args| {
        let form = node_arg(vm, args, 0)?;
        let core = core(vm);
        let c = &core.js.custom;
        const KEY: &str = "\u{1}sent";
        if let Some(l) = core.doc.found(form, false, KEY) {
            return Ok(super::collection::node_list(vm, l));
        }
        let root = core.doc.root(form);
        // Elements of scripts become controls without a change to the document.
        let mut steady = true;
        let list = core.doc.descendants(root).filter(|&n| {
            core.doc.element(n).is_some_and(|e| {
                steady &= !e.name.contains('-');
                matches!(&*e.name, "button" | "input" | "select" | "textarea")
                    || html::is_face(e)
                    || c.early.contains(&n) && c.look_up(core.registry_of(n), e).is_some_and(|i| c.defs[i].associated)
            }) && html::shown_form(core, n, n) == Some(form)
        });
        let list: Vec<NodeId> = list.collect();
        if steady {
            core.doc.remember(form, false, KEY, &list);
        }
        Ok(super::collection::node_list(vm, list))
    }),
    M::Fn("comesFrom", 2, super::event::comes_from),
    M::Fn("aimed", 1, |vm, _, args| {
        // What a reference to an element means, if there is one.
        let n = optional_node(vm, args, 0)?.and_then(|n| core(vm).doc.aim(n));
        Ok(wrap_opt(vm, n))
    }),
    M::Fn("labelsOf", 1, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        html::labels(vm, n)
    }),
    M::Fn("internalShadow", 1, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let core = core(vm);
        let s = core.doc.element(n).and_then(|e| e.shadow).filter(|s| !core.js.custom.foreign_roots.contains(s));
        Ok(wrap_opt(vm, s))
    }),
    M::Fn("ariaScope", 2, |vm, _, args| {
        let (n, x) = (node_arg(vm, args, 0)?, node_arg(vm, args, 1)?);
        Ok(Value::Bool(aria_scope(core(vm), n, x)))
    }),
    // `ariaElements(element, attribute, one)`: those that it refers to.
    M::Fn("ariaElements", 3, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        let one = matches!(arg(args, 2), Value::Bool(true));
        let core = core(vm);
        let list: Vec<NodeId> = if let Some(l) = core.references.get(&(n, name.clone())) {
            l.iter().copied().filter(|&x| aria_scope(core, n, x)).collect()
        } else {
            let Some(ids) = core.doc.attr(n, &name) else { return Ok(Value::Null) };
            let root = core.doc.root(n);
            let find = |id: &str| core.doc.descendants(root).find(|&x| core.doc.attr(x, "id") == Some(id));
            if one { find(ids).into_iter().collect() } else { ids.split_ascii_whitespace().filter_map(find).collect() }
        };
        let list = wrap_all(vm, &list);
        Ok(Value::Obj(vm.new_array(list)))
    }),
    // What an element is and has unless its attributes say otherwise.
    M::Fn("innate", 2, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        if arg(args, 2).is_nullish() {
            core(vm).innate.remove(&(n, name));
        } else {
            let v = text(vm, args, 2)?;
            core(vm).innate.insert((n, name), v);
        }
        Ok(Value::Undefined)
    }),
    M::Fn("innateElements", 2, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        let mut list = Vec::new();
        for v in vm.array_like(arg(args, 2))? {
            list.push(node(vm, v)?);
        }
        core(vm).references.insert((n, format!("innate {name}")), list);
        Ok(Value::Undefined)
    }),
    M::Fn("setAriaElements", 3, |vm, _, args| {
        let n = node_arg(vm, args, 0)?;
        let name = text(vm, args, 1)?;
        if arg(args, 2).is_nullish() {
            core(vm).remove_attribute(n, Namespace::Null, &name);
        } else {
            let mut list = Vec::new();
            for v in vm.array_like(arg(args, 2))? {
                list.push(node(vm, v)?);
            }
            let core = core(vm);
            core.set_attribute(n, &name, "");
            core.references.insert((n, name), list);
        }
        settle(vm);
        Ok(Value::Undefined)
    }),
    M::Fn("isUnknown", 1, |vm, _, args| {
        let name = text(vm, args, 0)?;
        Ok(Value::Bool(c::html_class(&name) == c::HTML_UNKNOWN))
    }),
    M::Fn("newRegistry", 2, new_registry),
    M::Fn("defineElement", 9, define_element),
    M::Fn("upgradeTree", 1, upgrade_tree),
    M::Fn("registryInitialize", 2, initialize),
    M::Fn("internalsOf", 1, internals_of),
];
pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    define(vm, o, "", NATIVES, None);
}
