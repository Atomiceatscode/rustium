//! Loading and running the scripts of a page, in step with its parser
//! (HTML Standard §4.12.1, §8.1.3 and §13.2.6).

use crate::core::{Core, Cors, Dirty, Parser};
use crate::fetcher::{Kind as Load, Payload};
use crate::js::{self, checkpoint, core, fire, fire_simple, js, report, settle, wrap, Target};
use rustium_dom::{Namespace, NodeData, NodeId};
use rustium_html::{Options, Step, TreeBuilder};
use rustium_js::code::Source;
use rustium_js::heap::{ObjId, Reaction, Value};
use rustium_js::string::Str;
use rustium_js::vm::Vm;
use rustium_net::{mime_essence, ReferrerPolicy};
use rustium_url::Url;
use std::collections::VecDeque;
use rustium_dom::quick::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Classic,
    Module,
    ImportMap,
}

enum State {
    Loading,
    Ready(Rc<Source>),
    /// The module that it is, by its place in the list of modules.
    Module(usize),
    Failed,
}

/// How a script asks for others that it imports.
#[derive(Clone, Default)]
struct Ways {
    nonce: String,
    by_parser: bool,
    policy: Option<ReferrerPolicy>,
    cors: Cors,
    /// Where it comes from, if not from the document itself.
    from: Option<Url>,
}

/// A `<script>` that has been prepared.
struct Script {
    node: NodeId,
    /// The document it was in when it was prepared.
    home: Option<NodeId>,
    external: bool,
    /// `document.write` has no place to write to.
    detached: bool,
    state: State,
    ways: Rc<Ways>,
}

enum Module {
    Loading,
    /// The request failed.
    Failed,
    /// The code cannot be run.
    Broken(Value),
    Ready(u32),
}

/// What a numbered request is for.
#[derive(Clone, Copy)]
enum Wanted {
    Script(usize),
    Module(usize),
}

#[derive(Default)]
struct ImportMap {
    imports: Vec<(String, Option<Url>)>,
    scopes: Vec<(String, Vec<(String, Option<Url>)>)>,
    /// What the modules at some addresses must be.
    integrity: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Phase {
    #[default]
    Loading,
    /// Parsed, and running the deferred scripts.
    Interactive,
    /// Waiting for everything that delays the `load` event.
    Loaded,
    Complete,
}

#[derive(Default)]
pub(crate) struct Scripts {
    /// The element of the classic script that is running.
    pub current: Option<NodeId>,
    /// Elements whose `async` was turned off by a script.
    pub not_async: HashSet<NodeId>,
    phase: Phase,
    /// Sounds and videos that keep the page from being loaded.
    pub holds: i32,
    /// Its `load` event is over.
    pub load_over: bool,
    list: Vec<Script>,
    /// The script that the parser waits for.
    blocking: Option<usize>,
    deferred: VecDeque<usize>,
    ordered: VecDeque<usize>,
    /// Scripts that run as soon as they arrive.
    eager: Vec<usize>,
    wanted: Vec<(Wanted, Cors, String)>,
    /// How the modules of a page are requested.
    pub module_cors: Cors,
    modules: Vec<Module>,
    module_at: HashMap<(String, String), usize>,
    module_urls: HashMap<u32, String>,
    /// Which module each import of a module is.
    links: HashMap<(u32, usize), usize>,
    /// The addresses of modules, and how they ask for others.
    module_from: HashMap<usize, (String, Rc<Ways>)>,
    module_ways: HashMap<u32, Rc<Ways>>,
    /// Scripts of other origins, whose errors say nothing to the page, and
    /// whether one of them runs.
    pub muted: HashSet<String>,
    pub is_muted: bool,
    /// Modules that links wait for.
    ahead: Vec<(Option<NodeId>, usize)>,
    /// Calls of `import()` with the promise that each settles.
    imports: Vec<(usize, ObjId)>,
    map: ImportMap,
    /// Turns of `advance` that have not finished.
    running: bool,
    /// There is more to do right away.
    pub hurry: bool,
    /// Modules that came when the page was about to be drawn. Reading them takes
    /// long, so they wait for that.
    late: VecDeque<(u32, Result<Payload, String>)>,
    /// The page has been drawn since all of it is there.
    pub seen: bool,
    /// The same for the part before the first script that came with much of a
    /// page, and that script while it waits.
    pub glimpsed: bool,
    next: Option<NodeId>,
    /// A script is ready that takes long.
    weighty: bool,
    /// The script that is being prepared comes from the parser.
    pub by_parser: bool,
    /// Scripts that `document.write` can write after.
    nesting: u32,
    /// Scripts that may not begin the page again by writing.
    external: u32,
    /// The document is about to go.
    pub leaving: bool,
    /// Nobody sees the page any more.
    pub hidden: bool,
    /// The parser has made elements that are now looked at, and constructors
    /// that run because of that.
    pub settling: bool,
    pub constructing: u32,
    /// Parsers of documents without a window.
    loose: HashMap<NodeId, Box<TreeBuilder>>,
}

impl Scripts {
    /// Whether all is there that came with the page, and no parser is at work.
    pub fn is_settled(&self) -> bool {
        self.phase == Phase::Complete && self.loose.is_empty() && self.nesting == 0
    }
    /// The elements that something is still to happen with.
    pub fn each_node(&self, f: &mut dyn FnMut(NodeId)) {
        self.list.iter().flat_map(|s| [Some(s.node), s.home]).flatten().for_each(&mut *f);
        self.ahead.iter().filter_map(|a| a.0).chain(self.next).for_each(f);
    }
    /// Whether there are modules that waited for the page to be drawn.
    pub fn has_late(&self) -> bool {
        !self.late.is_empty()
    }
    /// Whether the parser is done, but not the scripts that wait for that.
    pub fn is_parsed(&self) -> bool {
        matches!(self.phase, Phase::Interactive)
    }
    pub fn readiness(&self) -> &'static str {
        match self.phase {
            Phase::Loading => "loading",
            Phase::Interactive | Phase::Loaded => "interactive",
            Phase::Complete => "complete",
        }
    }
    /// Forgets all that is left to do.
    pub fn finish(&mut self) {
        self.phase = Phase::Complete;
        self.load_over = true;
        self.blocking = None;
        self.deferred.clear();
        self.ordered.clear();
        self.eager.clear();
        self.imports.clear();
        self.late.clear();
        self.next = None;
        self.weighty = false;
        self.hurry = false;
    }
    pub fn is_complete(&self) -> bool {
        self.phase == Phase::Complete
    }
    /// Whether a script made by other scripts runs without waiting for others.
    pub fn forces_async(&self, n: NodeId) -> bool {
        !self.not_async.contains(&n)
    }
    pub fn trace(&self, out: &mut Vec<Value>) {
        out.extend(self.imports.iter().map(|i| Value::Obj(i.1)));
        out.extend(self.modules.iter().filter_map(|m| match m {
            Module::Broken(e) => Some(*e),
            _ => None,
        }));
    }
}

pub(crate) const JAVASCRIPT: &[&str] = &[
    "application/ecmascript", "application/javascript", "application/x-ecmascript", "application/x-javascript",
    "text/ecmascript", "text/javascript", "text/javascript1.0", "text/javascript1.1", "text/javascript1.2",
    "text/javascript1.3", "text/javascript1.4", "text/javascript1.5", "text/jscript", "text/livescript",
    "text/x-ecmascript", "text/x-javascript",
];

pub(crate) fn is_javascript(mime: &str) -> bool {
    JAVASCRIPT.contains(&mime)
}

fn type_of(core: &Core, n: NodeId) -> Option<Type> {
    let e = core.doc.element(n)?;
    let language = e.attr("language").filter(|_| e.ns == Namespace::Html);
    let ty = match (e.attr("type"), language) {
        (Some(""), _) | (None, None | Some("")) => return Some(Type::Classic),
        (Some(t), _) if t.eq_ignore_ascii_case("module") => return Some(Type::Module),
        (Some(t), _) if t.eq_ignore_ascii_case("importmap") => return Some(Type::ImportMap),
        (Some(t), _) => t.trim_matches([' ', '\t', '\n', '\r', '\x0c']).to_ascii_lowercase(),
        (None, Some(l)) => format!("text/{}", l.to_ascii_lowercase()),
    };
    match ty.as_str() {
        t if JAVASCRIPT.contains(&t) => Some(Type::Classic),
        _ => None,
    }
}

/// A script that has everything it needs to run, or the reason why it never
/// will.
enum Prepared {
    No,
    Inline(Type, String),
    External(Type, Option<Url>),
}

fn examine(core: &mut Core, n: NodeId) -> Prepared {
    if core.started.contains(&n) || !core.in_page(n) {
        return Prepared::No;
    }
    let Some(ty) = type_of(core, n) else { return Prepared::No };
    let Some(e) = core.doc.element(n) else { return Prepared::No };
    let src = core.doc.script_address(n).map(str::to_string);
    let old = e.attr("for").zip(e.attr("event"));
    let skip = ty == Type::Classic
        && (e.attr("nomodule").is_some()
            || old.is_some_and(|(f, ev)| {
                let space = |c: char| c.is_ascii_whitespace();
                let ev = ev.trim_matches(space);
                let ev = ev.strip_suffix("()").unwrap_or(ev);
                !f.trim_matches(space).eq_ignore_ascii_case("window") || !ev.eq_ignore_ascii_case("onload")
            }));
    let text: String = core.doc.children(n).iter().filter_map(|&c| if let NodeData::Text(t) = &core.doc.node(c).data { Some(&**t) } else { None }).collect();
    if src.is_none() && text.is_empty() {
        return Prepared::No;
    }
    core.started.insert(n);
    if skip {
        return Prepared::No;
    }
    match src {
        Some(s) if ty != Type::ImportMap => {
            let url = (!s.is_empty()).then(|| core.resolve(&s).ok()).flatten();
            Prepared::External(ty, url)
        }
        Some(_) => Prepared::No,
        None => {
            let asker = core.asker_of(n, core.js.scripts.by_parser);
            if !core.may_inline(crate::policy::Inline::Script, &asker, &text) {
                return Prepared::No;
            }
            Prepared::Inline(ty, text)
        }
    }
}

fn add(vm: &mut Vm, mut s: Script) -> usize {
    s.home = core(vm).document_of(s.node);
    let l = &mut js(vm).scripts.list;
    l.push(s);
    l.len() - 1
}

/// How a script element asks for modules.
fn ways_of(core: &Core, n: NodeId) -> Ways {
    let asker = core.asker_of(n, core.js.scripts.by_parser);
    let cors = if Cors::from_attr(core.doc.attr(n, "crossorigin")) == Cors::Include { Cors::Include } else { Cors::No };
    Ways { nonce: asker.nonce, by_parser: asker.parser_inserted, policy: core.policy_of(n), cors, from: None }
}

fn inline_source(core: &mut Core, text: &str, ways: Rc<Ways>) -> Rc<Source> {
    let url = core.url.to_string();
    let mut first_line = 1;
    if core.js.scripts.by_parser {
        if let Some(i) = core.parser.as_mut().and_then(|p| p.input()) {
            first_line = i.line(&mut core.line).saturating_sub(text.matches('\n').count() as u32).max(1);
        }
    }
    Rc::new(Source { text: text.into(), url, base: core.base.to_string(), host: Some(ways), first_line, lines: Default::default(), before: Default::default() })
}

/// Makes the entry for a script and sends its request.
fn load(vm: &mut Vm, n: NodeId, ty: Type, url: Option<Url>, detached: bool) -> Option<usize> {
    let Some(url) = url else {
        core(vm).image_event(n, false);
        return None;
    };
    let ways = Rc::new(ways_of(core(vm), n));
    let i = add(vm, Script { node: n, home: None, external: true, detached, state: State::Loading, ways: ways.clone() });
    core(vm).lazy = detached;
    if ty == Type::Module {
        ask_for(vm, n);
        let m = want_module(vm, url, "", &ways, true);
        js(vm).scripts.list[i].state = State::Module(m);
        return Some(i);
    }
    let cors = Cors::from_attr(core(vm).doc.attr(n, "crossorigin"));
    ask_for(vm, n);
    if !request(vm, Wanted::Script(i), url, cors, "*/*") {
        js(vm).scripts.list[i].state = State::Failed;
    }
    Some(i)
}
/// Notes the element that a request is for.
fn ask_for(vm: &mut Vm, n: NodeId) {
    let core = core(vm);
    core.asker = core.asker_of(n, core.js.scripts.by_parser);
    core.asker_policy = core.policy_of(n);
}
fn request(vm: &mut Vm, w: Wanted, url: Url, cors: Cors, accept: &str) -> bool {
    let core = core(vm);
    let integrity = core.asker.integrity.clone();
    core.js.scripts.wanted.push((w, cors, integrity));
    let id = core.js.scripts.wanted.len() as u32 - 1;
    core.request_as(Load::Script(id), url, accept, cors)
}

/// Handles a script that the parser has reached the end of.
fn from_parser(vm: &mut Vm, n: NodeId) {
    js(vm).scripts.by_parser = true;
    parsed(vm, n);
    js(vm).scripts.by_parser = false;
}
fn parsed(vm: &mut Vm, n: NodeId) {
    core(vm).trust_text(n);
    if core(vm).doc.is_connected(n) && core(vm).document_of(n) != Some(js::page(vm)) {
        // It has been moved before it was complete.
        core(vm).started.insert(n);
        return;
    }
    let has = |vm: &mut Vm, a: &str| core(vm).doc.attr(n, a).is_some();
    let is_async = has(vm, "async");
    match examine(core(vm), n) {
        Prepared::No => {}
        Prepared::External(Type::Classic, url) => {
            let defer = has(vm, "defer");
            let Some(i) = load(vm, n, Type::Classic, url, is_async || defer) else { return };
            let s = &mut js(vm).scripts;
            if is_async {
                s.eager.push(i);
            } else if defer {
                s.deferred.push_back(i);
            } else {
                s.blocking = Some(i);
            }
        }
        Prepared::External(_, url) => {
            let Some(i) = load(vm, n, Type::Module, url, true) else { return };
            let s = &mut js(vm).scripts;
            if is_async {
                s.eager.push(i);
            } else {
                s.deferred.push_back(i);
            }
        }
        Prepared::Inline(Type::Classic, text) => {
            let ways = Rc::new(ways_of(core(vm), n));
            let source = inline_source(core(vm), &text, ways.clone());
            let i = add(vm, Script { node: n, home: None, external: false, detached: false, state: State::Ready(source), ways });
            if core(vm).pending_sheets > 0 {
                js(vm).scripts.blocking = Some(i);
            } else {
                run(vm, i);
            }
        }
        Prepared::Inline(Type::Module, text) => {
            let i = inline_module(vm, n, &text);
            let s = &mut js(vm).scripts;
            if is_async {
                s.eager.push(i);
            } else {
                s.deferred.push_back(i);
            }
        }
        Prepared::Inline(Type::ImportMap, text) => import_map(vm, &text),
    }
}

/// What a stream has to do with a script that it has come to.
pub(crate) enum Later {
    Nothing,
    /// The parser waits for it.
    Blocks(usize),
    /// It runs when everything is parsed.
    Deferred(usize),
}
/// A script that a stream has put into the page.
pub(crate) fn streamed(vm: &mut Vm, n: NodeId) -> Later {
    if !core(vm).in_page(n) {
        return Later::Nothing;
    }
    core(vm).trust_text(n);
    let has = |vm: &mut Vm, a: &str| core(vm).doc.attr(n, a).is_some();
    let is_async = has(vm, "async");
    match examine(core(vm), n) {
        Prepared::No => {}
        Prepared::External(ty, url) => {
            let module = ty == Type::Module;
            let defer = module || has(vm, "defer");
            let Some(i) = load(vm, n, ty, url, true) else { return Later::Nothing };
            if is_async {
                js(vm).scripts.eager.push(i);
            } else {
                return if defer { Later::Deferred(i) } else { Later::Blocks(i) };
            }
        }
        Prepared::Inline(Type::Classic, text) => {
            let ways = Rc::new(ways_of(core(vm), n));
            let source = inline_source(core(vm), &text, ways.clone());
            let i = add(vm, Script { node: n, home: None, external: false, detached: true, state: State::Ready(source), ways });
            run(vm, i);
        }
        Prepared::Inline(Type::Module, text) => {
            let i = inline_module(vm, n, &text);
            if !is_async {
                return Later::Deferred(i);
            }
            js(vm).scripts.eager.push(i);
        }
        Prepared::Inline(Type::ImportMap, text) => import_map(vm, &text),
    }
    Later::Nothing
}

/// Handles a script element that a script inserted or changed.
pub(crate) fn prepare(vm: &mut Vm, n: NodeId) {
    let before = std::mem::replace(&mut js(vm).scripts.by_parser, false);
    prepare_now(vm, n);
    js(vm).scripts.by_parser = before;
}
fn prepare_now(vm: &mut Vm, n: NodeId) {
    // What a script contains must have come from a trusted value.
    if crate::policy::trusted_state(&core(vm).rules.csp) > 0 && !core(vm).started.contains(&n) && core(vm).in_page(n) {
        let text = core(vm).doc.text_content(n);
        if type_of(core(vm), n).is_some() && core(vm).doc.script_address(n).is_none() && core(vm).trusted_text.get(&n).map_or("", |t| t.as_str()) != text {
            let v = vm.new_str(text.as_str());
            match js::html::script_text(vm, n, v, "HTMLScriptElement text") {
                Ok(t) if t != text => {
                    js::node::set_text(core(vm), n, &t);
                    if t.is_empty() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    core(vm).started.insert(n);
                    return;
                }
            }
        }
    }
    let forced = js(vm).scripts.forces_async(n);
    let is_async = forced || core(vm).doc.attr(n, "async").is_some();
    let i = match examine(core(vm), n) {
        Prepared::No => return,
        Prepared::External(ty, url) => load(vm, n, ty, url, true),
        Prepared::Inline(Type::Classic, text) => {
            let ways = Rc::new(ways_of(core(vm), n));
            let source = inline_source(core(vm), &text, ways.clone());
            let i = add(vm, Script { node: n, home: None, external: false, detached: false, state: State::Ready(source), ways });
            return run(vm, i);
        }
        Prepared::Inline(Type::Module, text) => Some(inline_module(vm, n, &text)),
        Prepared::Inline(Type::ImportMap, text) => return import_map(vm, &text),
    };
    let Some(i) = i else { return };
    let s = &mut js(vm).scripts;
    if is_async {
        s.eager.push(i);
    } else {
        s.ordered.push_back(i);
    }
}

/// Runs a script or reports that it could not be loaded.
pub(crate) fn run(vm: &mut Vm, i: usize) {
    js::enter(vm);
    let mark = vm.mark();
    let s = &js(vm).scripts.list[i];
    let (n, home) = (s.node, s.home);
    if core(vm).document_of(n) != home {
        // It has been moved away in the meantime.
        return;
    }
    let s = &mut js(vm).scripts.list[i];
    let (n, external, detached) = (s.node, s.external, s.detached);
    let state = std::mem::replace(&mut s.state, State::Failed);
    let guarded = external || matches!(state, State::Module(_));
    js(vm).scripts.external += guarded as u32;
    js::ready(vm);
    // Kept alive while its script runs.
    wrap(vm, n);
    let mut writing = false;
    let ok = match state {
        State::Ready(source) => {
            let before = std::mem::replace(&mut js(vm).scripts.current, Some(n));
            let writes = !detached && core(vm).parser.is_some();
            if writes {
                begin_writing(vm);
            }
            let this = Value::Obj(vm.global_this);
            let (began, url) = (js::vitals::began(vm), source.url.clone());
            js(vm).vitals.within = true;
            let muted = js(vm).scripts.muted.contains(&source.url);
            let muted = std::mem::replace(&mut js(vm).scripts.is_muted, muted);
            let r = vm.compile_script(source).and_then(|f| {
                vm.keep(Value::Obj(f));
                vm.call(Value::Obj(f), this, &[])
            });
            if let Err(e) = r {
                report(vm, e);
            }
            js(vm).scripts.is_muted = muted;
            checkpoint(vm);
            js(vm).vitals.within = false;
            js::vitals::note_script(vm, began, "classic-script", |_| url.clone(), Some((url.clone(), String::new(), 0, 1, 1)));
            js(vm).scripts.current = before;
            writing = writes;
            true
        }
        State::Module(m) => match graph(vm, m) {
            Graph::Ready(id) => {
                let before = js(vm).scripts.current.take();
                let began = js::vitals::began(vm);
                js(vm).vitals.within = true;
                evaluate(vm, id);
                js(vm).vitals.within = false;
                let url = core(vm).doc.script_address(n).map(str::to_string).and_then(|u| core(vm).resolve(&u).ok()).unwrap_or_else(|| core(vm).url.clone()).to_string();
                js::vitals::note_script(vm, began, "module-script", |_| url.clone(), Some((url.clone(), String::new(), 0, 1, 1)));
                js(vm).scripts.current = before;
                true
            }
            Graph::Broken(e) => {
                report(vm, e);
                true
            }
            _ => false,
        },
        _ => false,
    };
    js(vm).scripts.external -= guarded as u32;
    if external || !ok {
        let url = core(vm).doc.script_address(n).unwrap_or("").to_string();
        if !ok {
            core(vm).log("error", &format!("Failed to load script: {url}"));
        }
        if !writing && !detached && core(vm).parser.is_some() {
            writing = true;
            begin_writing(vm);
        }
        fire_simple(vm, Target::Node(n), if ok { "load" } else { "error" }, false, false);
        checkpoint(vm);
    }
    // Its `load` event may write as well.
    if writing {
        end_writing(vm);
    }
    vm.release(mark);
}

fn evaluate(vm: &mut Vm, id: u32) {
    js::ready(vm);
    match vm.link_module(id) {
        Ok(()) => {
            let p = vm.evaluate_module(id);
            vm.keep(Value::Obj(p));
            let tell = |vm: &mut Vm, _: Value, args: &[Value]| -> Result<Value, Value> {
                report(vm, rustium_js::vm::arg(args, 0));
                Ok(Value::Undefined)
            };
            let rejected = Value::Obj(vm.new_native("", 1, tell));
            vm.keep(rejected);
            let u = Value::Undefined;
            vm.add_reaction(p, Reaction::Then { fulfilled: u, rejected, promise: u, resolve: u, reject: u });
        }
        Err(e) => report(vm, e),
    }
    checkpoint(vm);
}

fn begin_writing(vm: &mut Vm) {
    js(vm).scripts.nesting += 1;
    if let Some(p) = core(vm).parser.as_mut().and_then(|p| p.input()) {
        p.push_limit();
    }
}
fn end_writing(vm: &mut Vm) {
    js(vm).scripts.nesting -= 1;
    if let Some(p) = core(vm).parser.as_mut().and_then(|p| p.input()) {
        p.pop_limit();
    }
}

// ---- modules -----------------------------------------------------------

fn inline_module(vm: &mut Vm, n: NodeId, text: &str) -> usize {
    let mut ways = ways_of(core(vm), n);
    ways.from = Some(core(vm).base.clone()).filter(|b| *b != core(vm).url);
    let ways = Rc::new(ways);
    let source = inline_source(core(vm), text, ways.clone());
    let base = source.base.clone();
    let m = compiled(vm, source, base, &ways);
    let s = &mut js(vm).scripts;
    s.modules.push(m);
    let state = State::Module(s.modules.len() - 1);
    add(vm, Script { node: n, home: None, external: false, detached: true, state, ways })
}
fn compiled(vm: &mut Vm, source: Rc<Source>, base: String, ways: &Rc<Ways>) -> Module {
    match vm.new_module(source) {
        Ok(id) => {
            js(vm).scripts.module_ways.insert(id, ways.clone());
            js(vm).scripts.module_urls.insert(id, base);
            Module::Ready(id)
        }
        Err(e) => Module::Broken(e),
    }
}

/// The module at an address, requested if this is the first time. With
/// `asked` it has been noted already who asks.
fn want_module(vm: &mut Vm, url: Url, ty: &str, ways: &Rc<Ways>, asked: bool) -> usize {
    if !asked {
        let core = core(vm);
        core.asker = crate::policy::Asker { nonce: ways.nonce.clone(), parser_inserted: ways.by_parser, ..Default::default() };
        core.asker_policy = ways.policy;
        core.asker_from = ways.from.clone();
    }
    let key = (url.to_string(), ty.to_string());
    if let Some(&m) = js(vm).scripts.module_at.get(&key) {
        if let Some(id) = js(vm).scripts.wanted.iter().position(|w| matches!(w.0, Wanted::Module(x) if x == m)) {
            core(vm).promote(&Load::Script(id as u32));
        }
        core(vm).forget_asker();
        return m;
    }
    let s = &mut js(vm).scripts;
    s.modules.push(Module::Loading);
    let m = s.modules.len() - 1;
    s.module_from.insert(m, (key.0.clone(), ways.clone()));
    s.module_at.insert(key, m);
    let cors = match (js(vm).scripts.module_cors, ways.cors) {
        (Cors::No, Cors::Include) => Cors::Include,
        (Cors::No, _) => Cors::SameOrigin,
        (c, _) => c,
    };
    if !matches!(ty, "" | "css" | "json" | "text") {
        core(vm).forget_asker();
        let e = vm.type_error(format!("\"{ty}\" is not a valid module type."));
        js(vm).scripts.modules[m] = Module::Broken(e);
        return m;
    }
    if core(vm).asker.integrity.is_empty() {
        let known = js(vm).scripts.map.integrity.iter().find(|i| i.0 == url.to_string()).map(|i| i.1.clone());
        core(vm).asker.integrity = known.unwrap_or_default();
    }
    core(vm).asker.what = match ty {
        "css" => Some(crate::policy::Use::Style),
        "json" | "text" => Some(crate::policy::Use::Connect),
        _ => None,
    };
    let accept = match ty {
        "json" => "application/json,*/*;q=0.5",
        "css" => "text/css,*/*;q=0.1",
        "text" => "text/plain,*/*;q=0.5",
        _ => "*/*",
    };
    if !request(vm, Wanted::Module(m), url, cors, accept) {
        js(vm).scripts.modules[m] = Module::Failed;
    }
    m
}

/// Requests a module that a link names, and nothing that it imports.
pub(crate) fn want_ahead(vm: &mut Vm, n: Option<NodeId>, url: Url, ty: &str, cors: Cors) {
    let before = std::mem::replace(&mut js(vm).scripts.module_cors, cors);
    let count = js(vm).scripts.wanted.len();
    let ways = Rc::new(Ways { nonce: core(vm).asker.nonce.clone(), policy: core(vm).asker_policy, cors, ..Default::default() });
    let m = want_module(vm, url, ty, &ways, true);
    js(vm).scripts.module_cors = before;
    if js(vm).scripts.wanted.len() > count && matches!(js(vm).scripts.modules[m], Module::Loading) {
        core(vm).set_aside(Load::Script(count as u32));
    }
    core(vm).forget_asker();
    js(vm).scripts.ahead.push((n, m));
    tell_ahead(vm);
}
/// Fires the events of links whose modules are there.
fn tell_ahead(vm: &mut Vm) {
    let s = &mut js(vm).scripts;
    let (still, over) = std::mem::take(&mut s.ahead).into_iter().partition(|a| matches!(s.modules[a.1], Module::Loading));
    s.ahead = still;
    for (n, m) in over {
        let ok = !matches!(js(vm).scripts.modules[m], Module::Failed);
        crate::ahead::told(core(vm), n, ok);
    }
}

enum Graph {
    Loading,
    Failed(String),
    Broken(Value),
    Ready(u32),
}

/// Whether a module and everything that it imports is there. Requests what
/// is not.
fn graph(vm: &mut Vm, root: usize) -> Graph {
    let mut stack = vec![root];
    let mut seen = HashSet::default();
    let mut loading = false;
    // What could not be loaded counts for more than what cannot be read.
    let mut broken = None;
    while let Some(m) = stack.pop() {
        if !seen.insert(m) {
            continue;
        }
        let id = match &js(vm).scripts.modules[m] {
            Module::Loading => {
                loading = true;
                continue;
            }
            Module::Failed => {
                return Graph::Failed(js(vm).scripts.module_from.get(&m).map_or(String::new(), |x| x.0.clone()));
            }
            Module::Broken(e) => {
                broken = broken.or(Some(*e));
                continue;
            }
            Module::Ready(id) => *id,
        };
        let base = js(vm).scripts.module_urls.get(&id).cloned().unwrap_or_default();
        let ways = js(vm).scripts.module_ways.get(&id).cloned().unwrap_or_default();
        let mut found = Vec::new();
        for (i, (specifier, ty)) in vm.module_requests(id).into_iter().enumerate() {
            let target = match js(vm).scripts.links.get(&(id, i)) {
                Some(&t) => t,
                None => {
                    let url = match resolve(vm, &specifier.to_string(), &base) {
                        Ok(u) => u,
                        Err(why) => {
                            let e = vm.type_error(why);
                            js(vm).scripts.modules[m] = Module::Broken(e);
                            broken = broken.or(Some(e));
                            break;
                        }
                    };
                    let t = want_module(vm, url, &ty.to_string(), &ways, false);
                    js(vm).scripts.links.insert((id, i), t);
                    t
                }
            };
            if let Module::Ready(t) = js(vm).scripts.modules[target] {
                vm.resolve_request(id, i, t);
            }
            found.push(target);
        }
        stack.extend(found.into_iter().rev());
    }
    if loading {
        return Graph::Loading;
    }
    if let Some(e) = broken {
        return Graph::Broken(e);
    }
    match js(vm).scripts.modules[root] {
        Module::Ready(id) => Graph::Ready(id),
        _ => Graph::Loading,
    }
}

fn import_map(vm: &mut Vm, text: &str) {
    let text = vm.new_str(text);
    let list = js::hosted(vm, "importMap", &[text]).and_then(|l| vm.array_like(l));
    let list = match list {
        Ok(l) => l,
        Err(e) => return report(vm, e),
    };
    let base = core(vm).base.clone();
    for row in list.chunks(3) {
        let [scope, key, target] = row else { break };
        let (key, target) = (vm.text(*key).to_string(), vm.text(*target).to_string());
        if let Value::Bool(_) = scope {
            let url = if ["/", "./", "../"].iter().any(|p| key.starts_with(p)) { base.join(&key) } else { Url::parse(&key) };
            if let Ok(u) = url {
                let list = &mut js(vm).scripts.map.integrity;
                if !list.iter().any(|i| i.0 == u.to_string()) {
                    list.push((u.to_string(), target));
                }
            }
            continue;
        }
        let like_url = |s: &str| {
            if s.starts_with('/') || s.starts_with("./") || s.starts_with("../") {
                base.join(s).ok()
            } else {
                Url::parse(s).ok()
            }
        };
        let entry = (like_url(&key).map_or(key, |u| u.to_string()), like_url(&target));
        let map = &mut js(vm).scripts.map;
        if scope.is_nullish() {
            map.imports.push(entry);
            continue;
        }
        let scope = vm.text(*scope).to_string();
        let Ok(scope) = base.join(&scope) else { continue };
        let map = &mut js(vm).scripts.map;
        let scope = scope.to_string();
        match map.scopes.iter_mut().find(|s| s.0 == scope) {
            Some(s) => s.1.push(entry),
            None => map.scopes.push((scope, vec![entry])),
        }
    }
    // Longer keys are more specific.
    let map = &mut js(vm).scripts.map;
    map.imports.sort_by(|a, b| b.0.cmp(&a.0));
    map.scopes.sort_by(|a, b| b.0.cmp(&a.0));
    map.scopes.iter_mut().for_each(|s| s.1.sort_by(|a, b| b.0.cmp(&a.0)));
}

/// The address that a specifier stands for.
fn resolve(vm: &mut Vm, specifier: &str, base: &str) -> Result<Url, String> {
    let page = core(vm).base.clone();
    let base = Url::parse(base).unwrap_or(page);
    let relative = ["/", "./", "../"].iter().any(|p| specifier.starts_with(p));
    let url = if relative { base.join(specifier).ok() } else { Url::parse(specifier).ok() };
    let normal = url.as_ref().map_or(specifier.to_string(), |u| u.to_string());
    let find = |l: &[(String, Option<Url>)]| {
        l.iter().find_map(|(k, target)| {
            if *k == normal {
                return Some(target.clone());
            }
            let rest = normal.strip_prefix(k.as_str()).filter(|_| k.ends_with('/'))?;
            Some(target.as_ref().and_then(|t| t.join(rest).ok()))
        })
    };
    let map = &js(vm).scripts.map;
    let from = base.to_string();
    let scopes = map.scopes.iter().filter(|(s, _)| *s == from || (s.ends_with('/') && from.starts_with(s.as_str())));
    let mapped = scopes.map(|s| &s.1).chain([&map.imports]).find_map(|l| find(l));
    match mapped {
        Some(Some(u)) => Ok(u),
        Some(None) => Err(format!("Failed to resolve module specifier '{specifier}'")),
        None => url.ok_or_else(|| {
            format!(
                "Failed to resolve module specifier \"{specifier}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            )
        }),
    }
}

/// How far a module that was started by itself is.
pub(crate) enum Outcome {
    Waiting,
    Done,
    Failed(String),
}

/// Loads the module that a worker consists of.
pub(crate) fn start_module(vm: &mut Vm, url: &Url, code: &str) -> usize {
    let text = url.to_string();
    let ways = Rc::new(Ways { from: Some(url.clone()), ..Default::default() });
    let m = compiled(vm, Vm::new_source_of(code, &text, 1, Some(ways.clone())), text.clone(), &ways);
    let s = &mut js(vm).scripts;
    s.modules.push(m);
    s.module_at.insert((text, String::new()), s.modules.len() - 1);
    s.modules.len() - 1
}
/// Runs it once everything is there.
/// With `whole` it has to get to its end at once and without an error.
pub(crate) fn run_module(vm: &mut Vm, m: usize, whole: bool) -> Outcome {
    match graph(vm, m) {
        Graph::Loading => return Outcome::Waiting,
        Graph::Failed(url) => return Outcome::Failed(format!("{url} could not be loaded")),
        // Code that cannot be parsed counts as not loaded.
        Graph::Broken(e) => return Outcome::Failed(vm.error_text(e)),
        Graph::Ready(id) if !whole => evaluate(vm, id),
        Graph::Ready(id) => {
            if let Err(e) = vm.link_module(id) {
                let why = vm.error_text(e);
                report(vm, e);
                return Outcome::Failed(why);
            }
            let p = vm.evaluate_module(id);
            checkpoint(vm);
            match vm.promise(p).map(|p| (p.state, p.value)) {
                Some((rustium_js::heap::PromiseState::Fulfilled, _)) => {}
                Some((rustium_js::heap::PromiseState::Rejected, e)) => return Outcome::Failed(vm.error_text(e)),
                _ => return Outcome::Failed("Top-level await is disallowed in service workers.".into()),
            }
        }
    }
    Outcome::Done
}

/// `import()`.
pub(crate) fn import(vm: &mut Vm, _: Option<u32>, specifier: Str, ty: Str, promise: ObjId) {
    if core(vm).drawing.is_world || core(vm).audio.is_world() {
        let e = vm.type_error("import() is disallowed on WorkletGlobalScope.");
        vm.reject_promise(promise, e);
        return;
    }
    load_import(vm, specifier, ty, promise);
}
/// The same without asking whether scripts may.
pub(crate) fn load_import(vm: &mut Vm, specifier: Str, ty: Str, promise: ObjId) {
    let base = vm.base_url();
    let ways = vm.host_of_script().and_then(|w| w.downcast::<Ways>().ok()).map(|w| Rc::new(Ways { by_parser: false, ..(*w).clone() }));
    match resolve(vm, &specifier.to_string(), &base) {
        Ok(url) => {
            // What failed before is tried again.
            let s = &mut js(vm).scripts;
            let failed = |m: &usize| matches!(s.modules[*m], Module::Failed);
            s.links.retain(|_, m| !failed(m));
            let m = want_module(vm, url, &ty.to_string(), &ways.unwrap_or_default(), false);
            js(vm).scripts.imports.push((m, promise));
            finish_imports(vm);
        }
        Err(m) => {
            let e = vm.type_error(m);
            vm.reject_promise(promise, e);
        }
    }
}

/// Settles the calls of `import()` whose modules are there.
fn finish_imports(vm: &mut Vm) -> bool {
    let mut i = 0;
    let mut any = false;
    while let Some(&(m, promise)) = js(vm).scripts.imports.get(i) {
        let g = graph(vm, m);
        if let Graph::Loading = g {
            i += 1;
            continue;
        }
        any = true;
        vm.keep(Value::Obj(promise));
        js(vm).scripts.imports.remove(i);
        match g {
            Graph::Ready(id) => vm.finish_import(id, promise),
            Graph::Broken(e) => vm.reject_promise(promise, e),
            Graph::Failed(url) => {
                let e = vm.type_error(format!("Failed to fetch dynamically imported module: {url}"));
                vm.reject_promise(promise, e);
            }
            Graph::Loading => {}
        }
    }
    any
}

pub(crate) fn import_meta(vm: &mut Vm, id: u32, meta: ObjId) {
    let url = js(vm).scripts.module_urls.get(&id).cloned().unwrap_or_default();
    let v = vm.new_str(url.as_str());
    vm.keep(v);
    vm.constant(meta, "url", v, rustium_js::heap::WEC);
    fn resolve_specifier(vm: &mut Vm, _: Value, args: &[Value]) -> Result<Value, Value> {
        let s = vm.to_text(rustium_js::vm::arg(args, 0))?;
        let base = vm.captured(0);
        let base = vm.text(base).to_string();
        match resolve(vm, &s, &base) {
            Ok(u) => Ok(vm.new_str(u.to_string())),
            Err(m) => Err(vm.type_error(m)),
        }
    }
    let f = vm.new_native_with("resolve", 1, resolve_specifier, vec![v], false);
    vm.constant(meta, "resolve", f, rustium_js::heap::WEC);
}

/// How large a document is for which it pays to be drawn before its scripts run.
const LARGE: usize = 500;
/// The same if the script is as long as this, in bytes.
const SMALL: usize = 100;
const LONG: usize = 100_000;

/// Whether a page, or much of it, is parsed and has its styles, but was not drawn
/// yet. Scripts that need not run before that let it go first.
pub(crate) fn comes_first(core: &Core) -> bool {
    let s = &core.js.scripts;
    let waits = s.is_parsed() && !s.seen || (s.next.is_some() || s.weighty) && !s.glimpsed;
    waits && !s.hidden && core.pending_sheets == 0 && core.worker.is_none() && core.doc.len() > if s.weighty { SMALL } else { LARGE } && !core.transition.holds()
}

/// The answer to one of the numbered requests.
pub(crate) fn received(vm: &mut Vm, id: u32, result: Result<Payload, String>) {
    let first = comes_first(core(vm));
    let s = &mut js(vm).scripts;
    let module = matches!(s.wanted.get(id as usize), Some((Wanted::Module(_), ..)));
    if module && (first || !s.late.is_empty()) {
        s.late.push_back((id, result));
        return;
    }
    take_in(vm, id, result);
}
fn take_in(vm: &mut Vm, id: u32, result: Result<Payload, String>) {
    let core_ = core(vm);
    core_.promote(&Load::Script(id));
    core_.pending = core_.pending.saturating_sub(1);
    let Some((w, cors, integrity)) = core_.js.scripts.wanted.get(id as usize).cloned() else { return };
    let r = match result {
        Ok(Payload::Response(r)) if cors == Cors::No || core_.may_read(&r, cors) => Some(r),
        Ok(Payload::Response(r)) => {
            let from = core_.origin_text().to_string();
            core_.log("error", &format!("Access to script at '{}' from origin '{from}' has been blocked by CORS policy.", r.url));
            None
        }
        _ => None,
    };
    // The page may insist on what the script is.
    let r = r.filter(|r| {
        let ok = (!crate::policy::is_known(&integrity) || cors != Cors::No || r.url.origin() == core_.origin) && crate::policy::is_intact(&integrity, &r.body);
        if !ok {
            core_.log("error", &format!("Failed to find a valid digest in the 'integrity' attribute for resource '{}'.", r.url));
        }
        ok
    });
    match w {
        Wanted::Script(i) => {
            let r = r.filter(|r| {
                let mime = mime_essence(&r.content_type());
                let nosniff = rustium_net::mime::is_strict(&r.headers);
                let script = JAVASCRIPT.contains(&mime.as_str());
                let wrong = ["image/", "audio/", "video/"].iter().any(|t| mime.starts_with(t)) || mime == "text/csv";
                !wrong && (script || !nosniff)
            });
            let charset = core(vm).js.scripts.list.get(i).map(|s| s.node);
            let charset = charset.and_then(|n| encoding_rs::Encoding::for_label(core(vm).doc.attr(n, "charset")?.as_bytes()));
            let charset = charset.or_else(|| Some(crate::encoding::named(core(vm).charset())));
            js(vm).scripts.list[i].state = match r {
                Some(r) => {
                    let text = rustium_net::decode_css(&r.body, &r.content_type(), charset);
                    let core_ = core(vm);
                    let is_other = |u: &Url| matches!(u.scheme.as_str(), "http" | "https") && u.origin() != core_.origin;
                    let muted = cors == Cors::No && (is_other(&r.url) || r.timing.as_ref().is_some_and(|t| t.hops.iter().any(|h| is_other(&h.0))));
                    let (s, at) = (&mut js(vm).scripts, r.url.to_string());
                    if muted {
                        s.muted.insert(at.clone());
                    } else {
                        s.muted.remove(&at);
                    }
                    let ways = Rc::new(Ways { from: Some(r.url.clone()), ..(*s.list[i].ways).clone() });
                    State::Ready(Vm::new_source_of(&text, &at, 1, Some(ways)))
                }
                None => State::Failed,
            };
        }
        Wanted::Module(m) => {
            let ty = js(vm).scripts.module_at.iter().find(|x| *x.1 == m).map(|x| x.0 .1.clone()).unwrap_or_default();
            let new = match r {
                Some(r) => {
                    let mime = mime_essence(&r.content_type());
                    // Always UTF-8, whatever it begins with.
                    let text = String::from_utf8_lossy(r.body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&r.body)).into_owned();
                    let url = r.url.to_string();
                    let fits = match ty.as_str() {
                        "json" => matches!(mime.as_str(), "application/json" | "text/json") || mime.ends_with("+json"),
                        "css" => mime == "text/css",
                        t => t == "text",
                    };
                    if fits {
                        data_module(vm, &url, &text, &ty)
                    } else if ty.is_empty() && JAVASCRIPT.contains(&mime.as_str()) {
                        let mut ways = js(vm).scripts.module_from.get(&m).map(|x| (*x.1).clone()).unwrap_or_default();
                        ways.policy = r.headers.all("referrer-policy").and_then(|p| ReferrerPolicy::from_header(&p)).or(ways.policy);
                        ways.from = Some(r.url.clone());
                        let ways = Rc::new(ways);
                        compiled(vm, Vm::new_source_of(&text, &url, 1, Some(ways.clone())), url, &ways)
                    } else {
                        core(vm).log("error", &format!("Failed to load module script {url}: its type is \"{mime}\""));
                        Module::Failed
                    }
                }
                None => Module::Failed,
            };
            let failed = matches!(new, Module::Failed);
            js(vm).scripts.modules[m] = new;
            // Others may ask for it without being as strict.
            let s = &mut js(vm).scripts;
            if failed {
                s.module_at.retain(|_, x| *x != m);
            }
            tell_ahead(vm);
        }
    }
}

/// A module whose only export is what a file contains.
fn data_module(vm: &mut Vm, url: &str, text: &str, ty: &str) -> Module {
    let text = vm.new_str(text);
    let name = match ty {
        "json" => "parseJSON",
        "css" => "parseSheet",
        _ => "keepText",
    };
    let at = vm.new_str(url);
    vm.keep(at);
    match js::hosted(vm, name, &[text, at]) {
        Ok(v) => Module::Ready(vm.new_value_module(url, &[("default", v)])),
        Err(e) => Module::Broken(e),
    }
}

// ---- the order of things -----------------------------------------------

enum Readiness {
    Yes,
    No,
}
fn ready(vm: &mut Vm, i: usize) -> Readiness {
    match js(vm).scripts.list[i].state {
        State::Loading => Readiness::No,
        State::Module(m) => match graph(vm, m) {
            Graph::Loading => Readiness::No,
            _ => Readiness::Yes,
        },
        _ => Readiness::Yes,
    }
}
pub(crate) fn is_ready(vm: &mut Vm, i: usize) -> bool {
    matches!(ready(vm, i), Readiness::Yes)
}

/// Runs one of the scripts that do not wait for the parser.
/// Whether a script that is ready lets the page be drawn first, as it takes
/// long and there is something to see.
fn gives_way(vm: &mut Vm, i: usize) -> bool {
    let core = core(vm);
    let s = &mut core.js.scripts;
    if s.glimpsed || s.weighty || !matches!(&s.list[i].state, State::Ready(t) if t.text.len() > LONG) {
        return false;
    }
    let doc = &core.doc;
    s.weighty = doc.document_element().is_some_and(|h| doc.children(h).iter().any(|&k| doc.is_html(k, "body")));
    comes_first(core)
}

fn run_eager(vm: &mut Vm) -> bool {
    if finish_imports(vm) {
        checkpoint(vm);
    }
    for k in 0..js(vm).scripts.eager.len() {
        let i = js(vm).scripts.eager[k];
        if is_ready(vm, i) {
            if gives_way(vm, i) {
                return false;
            }
            js(vm).scripts.eager.remove(k);
            run(vm, i);
            return true;
        }
    }
    if let Some(&i) = js(vm).scripts.ordered.front() {
        if is_ready(vm, i) {
            js(vm).scripts.ordered.pop_front();
            run(vm, i);
            return true;
        }
    }
    false
}

/// Continues with parsing and running scripts as far as possible.
pub(crate) fn advance(vm: &mut Vm) {
    if !vm.is_idle() || std::mem::replace(&mut js(vm).scripts.running, true) {
        return;
    }
    let begin = Instant::now();
    js(vm).scripts.hurry = false;
    while step(vm) {
        if begin.elapsed() > Duration::from_millis(40) {
            js(vm).scripts.hurry = true;
            break;
        }
    }
    js(vm).scripts.running = false;
}

fn step(vm: &mut Vm) -> bool {
    let first = comes_first(core(vm));
    if !js(vm).scripts.late.is_empty() && !first {
        if let Some((id, result)) = js(vm).scripts.late.pop_front() {
            take_in(vm, id, result);
            return true;
        }
    }
    if !core(vm).rules.links.is_empty() {
        crate::ahead::header(vm);
    }
    if !first && run_eager(vm) || js::markup::resume(vm) {
        return true;
    }
    if let Some(i) = js(vm).scripts.blocking {
        if first || core(vm).pending_sheets > 0 || !is_ready(vm, i) || gives_way(vm, i) {
            return false;
        }
        js(vm).scripts.blocking = None;
        run(vm, i);
        return true;
    }
    let held = js(vm).scripts.next.is_some();
    match js(vm).scripts.phase {
        Phase::Loading if held => {
            if first {
                return false;
            }
            if let Some(n) = js(vm).scripts.next.take() {
                from_parser(vm, n);
            }
            checkpoint(vm);
            true
        }
        Phase::Loading => match core(vm).parse() {
            Some(Step::Script(n)) => {
                settle_parsed(vm);
                checkpoint(vm);
                if core(vm).scripting && !js(vm).scripts.glimpsed && core(vm).doc.len() > LARGE {
                    js(vm).scripts.next = Some(n);
                    return true;
                }
                if core(vm).scripting {
                    from_parser(vm, n);
                }
                checkpoint(vm);
                true
            }
            Some(Step::Custom(n)) => {
                settle_parsed(vm);
                js::custom::parsed(vm, n);
                true
            }
            // That has been dealt with.
            Some(Step::Remove) => true,
            Some(Step::Paused) => {
                checkpoint(vm);
                false
            }
            Some(Step::Done) | None => {
                js(vm).scripts.phase = Phase::Interactive;
                js(vm).timers.reach(0);
                checkpoint(vm);
                changed_state(vm);
                true
            }
        },
        Phase::Interactive => {
            if let Some(&i) = js(vm).scripts.deferred.front() {
                if first || core(vm).pending_sheets > 0 || !is_ready(vm, i) {
                    return false;
                }
                js(vm).scripts.deferred.pop_front();
                run(vm, i);
                return true;
            }
            js(vm).scripts.phase = Phase::Loaded;
            js(vm).timers.reach(1);
            fire_simple(vm, Target::Node(js::page(vm)), "DOMContentLoaded", true, false);
            checkpoint(vm);
            js(vm).timers.reach(2);
            crate::interact::autofocus(vm);
            true
        }
        Phase::Loaded => {
            let core_ = core(vm);
            let s = &core_.js.scripts;
            // Images are found once there are styles.
            if core_.pending == 0 && core_.dirty >= Dirty::Some {
                core_.restyle();
                return true;
            }
            if core_.pending > 0 || s.holds > 0 || !core_.tasks.is_empty() || !s.eager.is_empty() || !s.ordered.is_empty() || js::frames::waiting(vm) || js::frames::departing(vm) {
                return false;
            }
            js(vm).scripts.phase = Phase::Complete;
            js(vm).timers.reach(3);
            changed_state(vm);
            js(vm).timers.reach(4);
            if js::is_listened(vm, "load") && !js::is_deaf(vm, "load") {
                // Pictures of vectors have loaded, the last one first.
                let page = js::page(vm);
                let doc = &core(vm).doc;
                let is_svg = |&n: &NodeId| doc.element(n).is_some_and(|e| e.ns == rustium_dom::Namespace::Svg && e.name == "svg");
                let l: Vec<NodeId> = doc.descendants(page).filter(is_svg).collect();
                for n in l.into_iter().rev() {
                    fire_simple(vm, Target::Node(n), "load", false, false);
                }
                let mark = vm.mark();
                let e = js::new_event(vm, js::classes::EVENT, "load", false, false, &[]);
                fire(vm, Target::Window, e);
                vm.release(mark);
            }
            checkpoint(vm);
            js(vm).timers.reach(5);
            js::frames::told(vm, "pageLoaded", &[]);
            if !js::frames::departing(vm) {
                js::frames::completed(vm, true);
            }
            if !js::frames::is_shown(vm) {
                return true;
            }
            js::fire_of(vm, Target::Window, js::classes::PAGE_TRANSITION_EVENT, "pageshow", &[]);
            checkpoint(vm);
            js(vm).scripts.load_over = true;
            let core_ = core(vm);
            let doc = &core_.doc;
            let refresh = |&n: &NodeId| doc.is_html(n, "meta") && doc.attr(n, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("refresh"));
            let content = doc.descendants(doc.page).find(refresh).and_then(|n| doc.attr(n, "content")).map(str::to_string);
            let content = core_.rules.refresh.take().or(content);
            if let Some(c) = content.filter(|_| js::frames::is_shown(vm)) {
                let c = vm.new_str(c);
                if let Err(e) = js::hosted(vm, "refresh", &[c]) {
                    js::report(vm, e);
                }
            }
            false
        }
        Phase::Complete => false,
    }
}

fn changed_state(vm: &mut Vm) {
    fire_simple(vm, Target::Node(js::page(vm)), "readystatechange", false, false);
    checkpoint(vm);
}

// ---- writing to the parser ---------------------------------------------

/// Parses what a script has written, as far as it goes.
fn parse_written(vm: &mut Vm) {
    while js(vm).scripts.blocking.is_none() {
        match core(vm).parse() {
            Some(Step::Script(n)) => {
                settle_parsed(vm);
                if core(vm).scripting {
                    from_parser(vm, n);
                }
            }
            Some(Step::Custom(n)) => {
                settle_parsed(vm);
                js::custom::parsed(vm, n);
            }
            _ => break,
        }
    }
    settle_parsed(vm);
}
/// Lets elements react that come from the parser.
fn settle_parsed(vm: &mut Vm) {
    let before = std::mem::replace(&mut js(vm).scripts.settling, true);
    settle(vm);
    js(vm).scripts.settling = before;
}

/// Whether scripts may write to a document at all now.
pub(crate) fn check_dynamic(vm: &mut Vm, d: NodeId) -> Result<(), Value> {
    if core(vm).is_xml(d) {
        return Err(js::failed(vm, "InvalidStateError", "Only HTML documents support this method."));
    }
    if js(vm).scripts.constructing > 0 {
        return Err(js::failed(vm, "InvalidStateError", "Custom Element constructor should not use this method."));
    }
    Ok(())
}
/// Lets the parser of a document without a window go on.
fn parse_loose(vm: &mut Vm, d: NodeId) {
    let Some(mut p) = js(vm).scripts.loose.remove(&d) else { return };
    let core_ = core(vm);
    let shown = (core_.doc.page, core_.doc.quirks);
    core_.doc.page = d;
    let step = loop {
        match p.resume(&mut core_.doc) {
            Step::Script(_) | Step::Custom(_) => {}
            Step::Remove => std::mem::take(&mut p.gone).into_iter().for_each(|n| core_.doc.detach(n)),
            s => break s,
        }
    };
    let quirks = core_.doc.quirks != rustium_dom::QuirksMode::NoQuirks;
    (core_.doc.page, core_.doc.quirks) = shown;
    core_.documents.entry(d).or_default().quirks = quirks;
    js::keep_from_running(core_, d);
    if step == Step::Done {
        for n in core_.doc.descendants(d).collect::<Vec<_>>() {
            js::own(core_, n, d);
        }
    }
    if step != Step::Done {
        js(vm).scripts.loose.insert(d, p);
    }
}

/// `document.write`.
pub(crate) fn write(vm: &mut Vm, d: NodeId, text: &str) {
    if d != js::page(vm) {
        if !js(vm).scripts.loose.contains_key(&d) {
            self::open(vm, d, None);
        }
        if let Some(p) = js(vm).scripts.loose.get_mut(&d) {
            p.input().write(text);
        }
        return parse_loose(vm, d);
    }
    let s = &js(vm).scripts;
    let nested = s.nesting > 0;
    let ignored = s.external > 0 || s.leaving;
    let open = core(vm).parser.as_mut().and_then(|p| p.input()).map(|p| p.open_ended);
    if open != Some(true) && !(open.is_some() && nested) {
        if ignored {
            // There is no place in the input that this belongs to.
            core(vm).log("warning", "Ignored a call to 'document.write()' from an asynchronously loaded script.");
            return;
        }
        let from = if core(vm).frames.is_empty() { vm.realm } else { vm.caller };
        self::open(vm, d, Some(from));
    }
    if let Some(p) = core(vm).parser.as_mut().and_then(|p| p.input()) {
        p.write(text);
    }
    parse_written(vm);
}

/// `document.open`: the page begins again.
/// `from` is the realm of the script that wants it.
pub(crate) fn open(vm: &mut Vm, d: NodeId, from: Option<u32>) {
    let shown = d == js::page(vm);
    if shown && (js(vm).scripts.nesting > 0 && core(vm).parser.is_some() || js(vm).scripts.leaving) {
        return;
    }
    for n in core(vm).everything_in(d) {
        js::forget_listeners(vm, Target::Node(n));
    }
    if shown {
        js::forget_listeners(vm, Target::Window);
    }
    core(vm).remove_children(d);
    if !shown {
        let mut p = Box::new(TreeBuilder::new("", &Options { scripting: false, shadow_roots: false }));
        p.input().open_ended = true;
        js(vm).scripts.loose.insert(d, p);
        return settle(vm);
    }
    if js::frames::is_shown(vm) {
        // The page now has the address of the one that writes it.
        if let Some(from) = from.filter(|&r| r != vm.realm) {
            let url = js::frames::within(vm, from, |vm| core(vm).url.without_fragment());
            let core_ = core(vm);
            core_.url = url;
            core_.fallback_base = None;
        }
        js::frames::reopened(vm);
        core(vm).actions.retain(|a| !matches!(a, crate::core::Action::Navigate { .. } | crate::core::Action::Reload));
    }
    let core_ = core(vm);
    core_.doc.quirks = rustium_dom::QuirksMode::NoQuirks;
    core_.rebase();
    let scripting = core_.scripting;
    let mut p = Box::new(TreeBuilder::new("", &Options { scripting, shadow_roots: true }));
    p.input().open_ended = true;
    core_.parser = Some(Parser::Html(p));
    core_.focused = None;
    core_.mark(Dirty::Sheets);
    let s = &mut js(vm).scripts;
    s.phase = Phase::Loading;
    s.hurry = true;
    s.blocking = None;
    s.deferred.clear();
    settle(vm);
}

/// `document.close`.
pub(crate) fn close(vm: &mut Vm, d: NodeId) {
    if let Some(p) = js(vm).scripts.loose.get_mut(&d) {
        p.input().open_ended = false;
        return parse_loose(vm, d);
    }
    if d != js::page(vm) {
        return;
    }
    let Some(p) = core(vm).parser.as_mut().and_then(|p| p.input()) else { return };
    if !p.open_ended {
        return;
    }
    p.open_ended = false;
    js(vm).scripts.hurry = true;
    parse_written(vm);
}

/// Shows other content, for `javascript:` URLs that return it.
pub(crate) fn replace_document(vm: &mut Vm, html: &str) {
    let page = js::page(vm);
    open(vm, page, None);
    write(vm, page, html);
    close(vm, page);
}
