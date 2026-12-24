//! Custom elements (HTML Standard §4.13).

use super::classes as c;
use super::*;
use std::collections::HashSet;

struct Definition {
    /// The name of the element, which differs for `extends`.
    local: String,
    ctor: ObjId,
    observed: Vec<String>,
    connected: Value,
    disconnected: Value,
    attribute: Value,
    /// It must not host a shadow tree.
    no_shadow: bool,
    /// Elements whose constructors are running, `None` once they have a
    /// `this`.
    making: Vec<Option<NodeId>>,
}

#[derive(Default)]
pub(crate) struct Registry {
    names: HashMap<String, usize>,
    ctors: HashMap<ObjId, usize>,
    defs: Vec<Definition>,
    /// The definition of each upgraded element. Failures have none.
    elements: HashMap<NodeId, Option<usize>>,
    /// Those that have one, for `:defined`.
    pub upgraded: Rc<HashSet<NodeId>>,
}

impl Registry {
    pub fn trace(&self, out: &mut Vec<Value>) {
        for d in &self.defs {
            out.extend([Value::Obj(d.ctor), d.connected, d.disconnected, d.attribute]);
        }
    }
    /// The definition for an element that has not been upgraded yet.
    fn find(&self, core: &Core, n: NodeId) -> Option<usize> {
        let e = core.doc.element(n).filter(|e| e.ns == Namespace::Html)?;
        let i = *self.names.get(e.attr("is").unwrap_or(&e.name))?;
        (self.defs[i].local == e.name).then_some(i)
    }
    fn is_defined(&self, n: NodeId) -> bool {
        self.upgraded.contains(&n)
    }
    fn defined(&mut self, n: NodeId, i: usize) {
        self.elements.insert(n, Some(i));
        Rc::make_mut(&mut self.upgraded).insert(n);
    }
}

/// Whether the definition for an element forbids shadow trees.
pub(super) fn lacks_shadow(vm: &mut Vm, n: NodeId) -> bool {
    let Some(e) = core(vm).doc.element(n) else { return false };
    let (local, is) = (e.name.clone(), e.attr("is").map(str::to_string));
    let r = &js(vm).custom;
    let i = r.elements.get(&n).copied().flatten().or_else(|| r.names.get(is.as_deref().unwrap_or(&local)).copied());
    i.is_some_and(|i| r.defs[i].no_shadow && r.defs[i].local == local)
}

/// `defineElement(name, local, constructor, observed, connected, disconnected,
/// attributeChanged)`.
pub(super) fn define_element(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let (name, local) = (text(vm, args, 0)?, text(vm, args, 1)?);
    let Some(ctor) = arg(args, 2).as_obj() else { return Ok(Value::Undefined) };
    let mut observed = Vec::new();
    for v in vm.array_like(arg(args, 3))? {
        observed.push(vm.to_text(v)?);
    }
    let d = Definition {
        local: local.clone(),
        ctor,
        observed,
        connected: arg(args, 4),
        disconnected: arg(args, 5),
        attribute: arg(args, 6),
        no_shadow: matches!(arg(args, 7), Value::Bool(true)),
        making: Vec::new(),
    };
    let r = &mut js(vm).custom;
    r.names.insert(name.clone(), r.defs.len());
    r.ctors.insert(ctor, r.defs.len());
    r.defs.push(d);
    let core = core(vm);
    let waiting: Vec<NodeId> = core
        .everything_in(core.doc.page)
        .into_iter()
        .filter(|&n| core.doc.element(n).is_some_and(|e| e.name == local && (local == name || e.attr("is") == Some(&name))))
        .collect();
    for n in waiting {
        upgrade(vm, n);
    }
    Ok(Value::Undefined)
}

/// The constructor of `HTMLElement` and all classes below it.
pub(super) fn construct(vm: &mut Vm, _: Value, _: &[Value]) -> Res {
    let Some(target) = vm.new_target.as_obj() else {
        return Err(vm.type_error("Failed to construct 'HTMLElement': Please use the 'new' operator, this DOM object constructor cannot be called as a function."));
    };
    let Some(&i) = js(vm).custom.ctors.get(&target) else { return Err(vm.type_error("Illegal constructor")) };
    let key = vm.heap.key("prototype");
    let proto = match vm.get(target, key)? {
        Value::Obj(p) => p,
        _ => js(vm).protos[c::HTML_ELEMENT as usize],
    };
    let d = &mut js(vm).custom.defs[i];
    let n = match d.making.last_mut() {
        Some(m) => match m.take() {
            Some(n) => n,
            None => return Err(vm.type_error("This instance is already constructed")),
        },
        None => {
            let name = d.local.clone();
            let n = core(vm).doc.create_element(Namespace::Html, &name, Vec::new());
            js(vm).custom.defined(n, i);
            n
        }
    };
    let o = wrap(vm, n);
    if let Some(o) = o.as_obj() {
        vm.force_proto(o, Some(proto));
    }
    Ok(o)
}

/// Turns an element into a custom element if there is a definition for it.
pub(super) fn upgrade(vm: &mut Vm, n: NodeId) -> bool {
    let core_ = core(vm);
    if core_.js.custom.elements.contains_key(&n) {
        return false;
    }
    let Some(i) = core_.js.custom.find(core_, n) else { return false };
    let custom = &mut js(vm).custom;
    custom.elements.insert(n, None);
    let d = &mut custom.defs[i];
    d.making.push(Some(n));
    let ctor = d.ctor;
    let mark = vm.mark();
    let this = wrap(vm, n);
    // Such code must not write to the parser that made the element.
    let parsing = js(vm).scripts.settling;
    js(vm).scripts.constructing += parsing as u32;
    let made = vm.construct(ctor, &[], ctor);
    js(vm).scripts.constructing -= parsing as u32;
    js(vm).custom.defs[i].making.pop();
    let made = made.and_then(|o| {
        if this.as_obj() == Some(o) {
            return Ok(());
        }
        Err(vm.type_error("The custom element constructor returned a different element"))
    });
    match made {
        Ok(()) => {
            js(vm).custom.defined(n, i);
            core(vm).touch_feature(n, rustium_css::Feature::Defined);
            let attrs = core(vm).doc.element(n).map_or(Vec::new(), |e| e.attrs.clone());
            for a in attrs {
                let ns = core(vm).doc.namespace_uri(a.ns).map(str::to_string);
                attribute(vm, n, &a.name, ns, None, Some(a.value));
            }
            if core(vm).in_page(n) {
                react(vm, n, |d| d.connected, &[]);
            }
        }
        Err(e) => report(vm, e),
    }
    vm.release(mark);
    checkpoint(vm);
    true
}

/// Calls one of the reactions of a custom element.
fn react(vm: &mut Vm, n: NodeId, which: fn(&Definition) -> Value, args: &[Value]) {
    let custom = &js(vm).custom;
    let Some(Some(i)) = custom.elements.get(&n) else { return };
    let f = which(&custom.defs[*i]);
    if !vm.is_callable(f) {
        return;
    }
    let mark = vm.mark();
    let this = wrap(vm, n);
    callback(vm, f, this, args);
    vm.release(mark);
}

pub(super) fn connected(vm: &mut Vm, n: NodeId) {
    if !core(vm).js.custom.is_defined(n) {
        upgrade(vm, n);
    } else {
        react(vm, n, |d| d.connected, &[]);
    }
}
pub(super) fn disconnected(vm: &mut Vm, n: NodeId) {
    react(vm, n, |d| d.disconnected, &[]);
}
pub(super) fn attribute(vm: &mut Vm, n: NodeId, name: &str, ns: Option<String>, old: Option<String>, new: Option<String>) {
    let custom = &js(vm).custom;
    let Some(Some(i)) = custom.elements.get(&n) else { return };
    if !custom.defs[*i].observed.iter().any(|o| o == name) {
        return;
    }
    let mut args = vec![vm.new_str(name)];
    for v in [old, new, ns] {
        let v = v.map_or(Value::Null, |v| vm.new_str(v));
        args.push(v);
    }
    react(vm, n, |d| d.attribute, &args);
}

/// `createElement`: elements with a definition are made by its constructor.
pub(super) fn create(vm: &mut Vm, document: NodeId, name: &str, is: Option<String>) -> Res {
    let def = js(vm).custom.names.get(name).copied().filter(|&i| js(vm).custom.defs[i].local == name);
    if let Some(i) = def.filter(|_| is.is_none()) {
        let ctor = js(vm).custom.defs[i].ctor;
        let made = vm.construct(ctor, &[], ctor).and_then(|o| match as_node(vm, Value::Obj(o)) {
            Some(n) if core(vm).doc.is_html(n, name) => Ok(o),
            _ => Err(vm.type_error("The result must implement HTMLElement interface")),
        });
        return Ok(match made {
            Ok(o) => {
                vm.keep(Value::Obj(o));
                Value::Obj(o)
            }
            Err(e) => {
                report(vm, e);
                let n = core(vm).doc.create_element(Namespace::Html, name, Vec::new());
                js(vm).custom.elements.insert(n, None);
                wrap(vm, n)
            }
        });
    }
    let n = core(vm).doc.create_element(Namespace::Html, name, Vec::new());
    node::own(core(vm), n, document);
    if let Some(is) = is {
        core(vm).doc.set_attr(n, "is", &is);
        upgrade(vm, n);
    }
    Ok(wrap(vm, n))
}

/// `customElements.upgrade()`.
pub(super) fn upgrade_tree(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let root = node_arg(vm, args, 0)?;
    for n in core(vm).everything_in(root) {
        upgrade(vm, n);
    }
    Ok(Value::Undefined)
}
