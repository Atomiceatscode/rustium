//! Methods that parse HTML into a place: `setHTML`, `appendHTML` and the
//! others, sanitized or not, all at once or as a stream (HTML Standard §8.5).

use super::*;
use crate::core::Parser;
use rustium_dom::{NodeData, NodeId};
use rustium_html::sieve::Sieve;
use rustium_html::{Options, Step, TreeBuilder};
use std::collections::{BTreeMap, VecDeque};

/// A parser that puts what is written to a stream into the page.
pub(crate) struct Stream {
    parser: Option<Parser>,
    runs: bool,
    /// What it puts things into.
    target: NodeId,
    /// The script that it waits for.
    blocking: Option<usize>,
    deferred: VecDeque<usize>,
    running: bool,
    stopped: bool,
    done: bool,
    closing: bool,
}

#[derive(Default)]
pub(crate) struct Streams {
    open: BTreeMap<u32, Stream>,
    last: u32,
    sieves: HashMap<String, Rc<Sieve>>,
}

impl Streams {
    /// Whether nothing is being written to.
    pub(super) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

/// The configuration that a string describes.
pub(super) fn sieve(core: &mut Core, key: &str) -> Rc<Sieve> {
    let l = &mut core.js.streams.sieves;
    if l.len() > 32 {
        l.clear();
    }
    l.entry(key.to_string()).or_insert_with(|| Rc::new(Sieve::read(key))).clone()
}
fn sieve_arg(vm: &mut Vm, v: Value) -> Res<Option<Rc<Sieve>>> {
    if v.is_nullish() {
        return Ok(None);
    }
    let key = vm.to_text(v)?;
    Ok(Some(sieve(core(vm), &key)))
}

/// The element that stands for a parent when its contents are parsed.
pub(super) fn context_of(core: &Core, n: NodeId) -> Option<NodeId> {
    let doc = &core.doc;
    match &doc.node(n).data {
        NodeData::Element(_) => Some(n),
        NodeData::Shadow(s) => Some(s.host),
        NodeData::Fragment if doc.inert.contains(&n) => {
            (0..doc.len()).map(|i| NodeId(i as u32)).find(|&t| doc.element(t).is_some_and(|e| e.template == Some(n)))
        }
        _ => None,
    }
}

struct Spot {
    parent: NodeId,
    before: Option<NodeId>,
    context: NodeId,
}

/// Where a method puts things. Nothing if the node is not in anything.
fn spot(vm: &mut Vm, n: NodeId, how: &str) -> Res<Option<Spot>> {
    let core_ = core(vm);
    let doc = &core_.doc;
    let around = matches!(how, "before" | "after" | "replaceWith");
    let (parent, before) = match how {
        "before" => (doc.parent(n), Some(n)),
        "after" | "replaceWith" => (doc.parent(n), doc.next_sibling(n)),
        _ => {
            let t = doc.element(n).and_then(|e| e.template).unwrap_or(n);
            (Some(t), doc.children(t).first().copied().filter(|_| how == "prepend"))
        }
    };
    let Some(parent) = parent else { return Ok(None) };
    let ok = !(around && doc.is_html(parent, "template") || how != "set" && doc.is_html(parent, "html"));
    match context_of(core_, parent).filter(|_| ok) {
        Some(context) => Ok(Some(Spot { parent, before, context })),
        None => Err(failed(vm, "HierarchyRequestError", "HTML cannot be put into this parent.")),
    }
}
fn is_script(core: &Core, n: NodeId) -> bool {
    core.doc.element(n).is_some_and(|e| e.name == "script" && matches!(e.ns, Namespace::Html | Namespace::Svg))
}

/// `insertHTML(node, how, html, sieve, runs, safe)`.
fn insert_html(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let (how, html) = (text(vm, args, 1)?, text(vm, args, 2)?);
    let sieve = sieve_arg(vm, arg(args, 3))?;
    let (runs, safe) = (vm.truthy(arg(args, 4)), vm.truthy(arg(args, 5)));
    let Some(s) = spot(vm, n, &how)? else { return Ok(Value::Undefined) };
    if safe && is_script(core(vm), s.context) {
        return Ok(Value::Undefined);
    }
    let f = node::parse_sieved(vm, s.parent, &html, runs, true, sieve.as_ref());
    let core = core(vm);
    match how.as_str() {
        "set" => core.remove_children(s.parent),
        "replaceWith" => core.remove(n),
        _ => {}
    }
    core.insert(s.parent, f, s.before);
    settle(vm);
    Ok(Value::Undefined)
}

/// `streamHTML(node, how, sieve, runs)`: gives the number of a new stream.
fn stream_html(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let n = node_arg(vm, args, 0)?;
    let how = text(vm, args, 1)?;
    let sieve = sieve_arg(vm, arg(args, 2))?;
    let runs = vm.truthy(arg(args, 3));
    let Some(s) = spot(vm, n, &how)? else {
        return Err(failed(vm, "HierarchyRequestError", "The node has no parent."));
    };
    if is_script(core(vm), s.context) {
        return Err(failed(vm, "NotSupportedError", "HTML cannot be streamed into a script."));
    }
    let core_ = core(vm);
    let mut p = Box::new(TreeBuilder::new("", &Options { scripting: core_.scripting && super::node::doc_of(core_, n) == core_.doc.page, shadow_roots: true }));
    p.input().open_ended = true;
    p.sieve = sieve;
    let quirks = core_.doc.quirks;
    p.stream(&mut core_.doc, s.context, (s.parent, s.before));
    core_.doc.quirks = quirks;
    let l = &mut core_.js.streams;
    l.last += 1;
    let id = l.last;
    let parser = Some(Parser::Html(p));
    l.open.insert(id, Stream { parser, runs, target: s.parent, blocking: None, deferred: VecDeque::new(), running: false, stopped: false, done: false, closing: false });
    match how.as_str() {
        "set" => core_.remove_children(s.parent),
        "replaceWith" => core_.remove(n),
        _ => {}
    }
    settle(vm);
    Ok(Value::Num(id as f64))
}

fn input(s: &mut Stream) -> Option<&mut TreeBuilder> {
    match &mut s.parser {
        Some(Parser::Html(p)) => Some(p),
        _ => None,
    }
}

/// Parses what a stream has got. Gives the name of the error that ends it.
fn pump(vm: &mut Vm, id: u32) -> Option<&'static str> {
    let mut failed = None;
    match js(vm).streams.open.get_mut(&id) {
        Some(s) if !s.running && !s.done => s.running = true,
        _ => return None,
    }
    while let Some(s) = js(vm).streams.open.get_mut(&id) {
        if s.stopped || s.blocking.is_some() {
            break;
        }
        let Some(mut p) = s.parser.take() else { break };
        let step = core(vm).parse_with(&mut p);
        let (lost, unclosed) = match &p {
            Parser::Html(p) => (p.lost, p.unclosed),
            _ => (false, None),
        };
        let Some(s) = js(vm).streams.open.get_mut(&id) else { break };
        s.parser = Some(p);
        let (runs, target) = (s.runs, s.target);
        settle(vm);
        if lost {
            failed = Some("HierarchyRequestError");
            break;
        }
        match step {
            Step::Script(n) if runs => {
                checkpoint(vm);
                if js(vm).streams.open.get(&id).is_some_and(|s| s.stopped) {
                    core(vm).started.insert(n);
                } else {
                    let later = script::streamed(vm, n);
                    if let Some(s) = js(vm).streams.open.get_mut(&id) {
                        match later {
                            script::Later::Blocks(i) => s.blocking = Some(i),
                            script::Later::Deferred(i) => s.deferred.push_back(i),
                            script::Later::Nothing => {}
                        }
                    }
                }
                checkpoint(vm);
            }
            Step::Script(n) => {
                core(vm).started.insert(n);
            }
            Step::Custom(n) => {
                // What is in an element that is not kept stays as it is.
                if core(vm).doc.root(n) == core(vm).doc.root(target) {
                    core(vm).try_upgrade(n);
                }
                settle(vm);
                checkpoint(vm);
            }
            // That has been dealt with.
            Step::Remove => {}
            Step::Paused => break,
            Step::Done => {
                core(vm).started.extend(unclosed);
                if let Some(s) = js(vm).streams.open.get_mut(&id) {
                    s.done = true;
                }
                break;
            }
        }
    }
    if let Some(s) = js(vm).streams.open.get_mut(&id) {
        s.running = false;
        if s.stopped || failed.is_some() || s.done && s.deferred.is_empty() {
            js(vm).streams.open.remove(&id);
        } else if s.done {
            js(vm).scripts.hurry = true;
        }
    }
    failed
}

/// Runs a script that a stream has waited for.
pub(crate) fn resume(vm: &mut Vm) -> bool {
    if js(vm).streams.open.is_empty() {
        return false;
    }
    let next = |s: &Stream| s.blocking.or(s.deferred.front().copied().filter(|_| s.done)).filter(|_| !s.running);
    let waiting: Vec<(u32, usize)> = js(vm).streams.open.iter().filter_map(|(&id, s)| Some((id, next(s)?))).collect();
    for (id, i) in waiting {
        if !script::is_ready(vm, i) {
            continue;
        }
        let Some(s) = js(vm).streams.open.get_mut(&id) else { continue };
        if s.blocking.take().is_none() {
            s.deferred.pop_front();
            if s.deferred.is_empty() {
                js(vm).streams.open.remove(&id);
            }
            script::run(vm, i);
            return true;
        }
        script::run(vm, i);
        let e = pump(vm, id);
        ended(vm, id, e);
        return true;
    }
    false
}
/// Tells the script side when a stream has ended by itself.
fn ended(vm: &mut Vm, id: u32, error: Option<&str>) {
    let over = js(vm).streams.open.get(&id).is_none_or(|s| s.done);
    if over {
        let e = error.map_or(Value::Null, |e| vm.new_str(e));
        if let Err(e) = hosted(vm, "streamEnded", &[Value::Num(id as f64), e]) {
            report(vm, e);
        }
        checkpoint(vm);
    }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    define(vm, o, "", NATIVES, None);
}
const NATIVES: &[M] = &[
    // Whether a method has anything to do at a node. It can fail there.
    M::Fn("markupSpot", 2, |vm, _, args| {
        let (n, how) = (node_arg(vm, args, 0)?, text(vm, args, 1)?);
        let (safe, streams) = (vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
        let s = spot(vm, n, &how)?;
        let script = s.is_some_and(|s| is_script(core(vm), s.context));
        if streams && script {
            return Err(failed(vm, "NotSupportedError", "HTML cannot be streamed into a script."));
        }
        if streams && core(vm).doc.parent(n).is_none() && matches!(how.as_str(), "before" | "after" | "replaceWith") {
            return Err(failed(vm, "HierarchyRequestError", "The node has no parent."));
        }
        let lone = core(vm).doc.parent(n).is_none() && matches!(how.as_str(), "before" | "after" | "replaceWith");
        Ok(Value::Bool(!lone && !(safe && script)))
    }),
    M::Fn("insertHTML", 6, insert_html),
    M::Fn("streamHTML", 4, stream_html),
    // The name of an error, or nothing.
    M::Fn("streamWrite", 2, |vm, _, args| {
        let (id, t) = (number(vm, args, 0)? as u32, text(vm, args, 1)?);
        let core_ = core(vm);
        let Some(p) = core_.js.streams.open.get_mut(&id).and_then(input) else { return Ok(Value::Null) };
        if p.is_displaced(&core_.doc) {
            core_.js.streams.open.remove(&id);
            return string(vm, "HierarchyRequestError");
        }
        p.input().append(&t);
        let e = pump(vm, id);
        Ok(e.map_or(Value::Null, |e| vm.new_str(e)))
    }),
    // The name of an error, true if all is parsed, or false if that comes
    // later.
    M::Fn("streamClose", 1, |vm, _, args| {
        let id = number(vm, args, 0)? as u32;
        if let Some(s) = js(vm).streams.open.get_mut(&id) {
            s.closing = true;
            if let Some(p) = input(s) {
                p.input().open_ended = false;
            }
        }
        if let Some(e) = pump(vm, id) {
            return string(vm, e);
        }
        Ok(Value::Bool(js(vm).streams.open.get(&id).is_none_or(|s| s.done)))
    }),
    M::Fn("streamAbort", 1, |vm, _, args| {
        let id = number(vm, args, 0)? as u32;
        let core_ = core(vm);
        let Some(s) = core_.js.streams.open.get_mut(&id) else { return Ok(Value::Undefined) };
        s.stopped = true;
        let running = s.running;
        let open = input(s).map(|p| p.open_elements().to_vec()).unwrap_or_default();
        let doc = &core_.doc;
        core_.started.extend(open.into_iter().filter(|&n| doc.element(n).is_some_and(|e| e.name == "script")));
        if !running {
            core_.js.streams.open.remove(&id);
        }
        Ok(Value::Undefined)
    }),
    M::Fn("handlerNames", 0, |vm, _, _| Ok(window::strings(vm, event::handler_names().map(str::to_string).collect()))),
];
