//! A shell for the JavaScript engine.
//!
//! ```text
//! rustium-js file.js            run a script (or a module, if it ends in .mjs)
//! rustium-js -e 'code'          run code and print its value
//! rustium-js --test262 DIR [part of a path…]
//!                               run the conformance tests of TC39
//! ```

use rustium_js::heap::{Kind, ObjId, Value};
use rustium_js::string::{Str, StrBuf};
use rustium_js::vm::{arg, Res, Vm};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Rust recursion needs room: parsing nested code, or `toString` calling
/// `toString`.
const STACK: usize = 256 << 20;
const STACK_FOR_CODE: usize = 200 << 20;

/// What the hooks need to know.
#[derive(Default)]
struct Host {
    agents: Arc<Agents>,
    inbox: Option<std::sync::mpsc::Receiver<Memory>>,
    output: Vec<String>,
    print: bool,
    modules: HashMap<PathBuf, u32>,
    deadline: Option<Instant>,
}

fn host(vm: &mut Vm) -> &mut Host {
    vm.host.as_mut().and_then(|h| h.downcast_mut()).expect("set by new_vm")
}

fn new_vm(print: bool, stress: bool) -> Vm {
    let mut vm = Vm::new();
    vm.set_stack_size(STACK_FOR_CODE);
    vm.host = Some(Box::new(Host { print, ..Host::default() }));
    vm.hooks.import = Some(import);
    vm.hooks.tick = Some(|vm| host(vm).deadline.is_none_or(|d| Instant::now() < d));
    vm.hooks.import_meta = Some(|vm, id, o| {
        let url = vm.modules[id as usize].url.clone();
        let url = vm.new_str(url);
        vm.constant(o, "url", url, 7);
    });
    let g = vm.global;
    vm.method(g, "print", 1, |vm, _, args| {
        let mut line = Vec::new();
        for &v in args {
            line.push(match v {
                Value::Sym(_) => vm.describe(v),
                _ => vm.to_text(v)?,
            });
        }
        let line = line.join(" ");
        if host(vm).print {
            println!("{line}");
        } else {
            host(vm).output.push(line);
        }
        Ok(Value::Undefined)
    });
    vm.method(g, "gc", 0, |vm, _, _| {
        // Takes place at the next opportunity.
        vm.heap.ask_for_collection();
        Ok(Value::Undefined)
    });
    let console = vm.new_object();
    let k = vm.heap.key("print");
    let print = vm.get(g, k).unwrap_or_default();
    vm.constant(console, "log", print, 7);
    vm.constant(g, "console", console, 5);
    vm.stress = stress;
    vm
}

/// Loads a module and all it needs, without running anything.
fn load(vm: &mut Vm, path: &Path, ty: &Str) -> Res<u32> {
    let path = path.canonicalize().unwrap_or(path.to_path_buf());
    if let Some(&id) = host(vm).modules.get(&path) {
        return Ok(id);
    }
    let text = match std::fs::read(&path) {
        Ok(t) => t,
        Err(e) => return Err(vm.type_error(format!("Cannot load {}: {e}", path.display()))),
    };
    let url = path.to_string_lossy().into_owned();
    let ty = ty.to_string();
    if !ty.is_empty() && ty != "json" {
        return Err(vm.type_error(format!("'{ty}' is not a valid module type.")));
    }
    if ty == "json" || path.extension().is_some_and(|e| e == "json") {
        let v = vm.parse_json(&decode(&text))?;
        let id = vm.new_value_module(&url, &[("default", v)]);
        host(vm).modules.insert(path, id);
        return Ok(id);
    }
    let source = Vm::new_source(&String::from_utf8_lossy(&text), &url, 1);
    let id = vm.new_module(source)?;
    host(vm).modules.insert(path.clone(), id);
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for (i, (r, ty)) in vm.module_requests(id).into_iter().enumerate() {
        let r = match load(vm, &dir.join(r.to_string()), &ty) {
            Ok(r) => r,
            Err(e) => {
                // Trying again must fail again.
                host(vm).modules.remove(&path);
                return Err(e);
            }
        };
        vm.resolve_request(id, i, r);
    }
    Ok(id)
}

fn import(vm: &mut Vm, from: Option<u32>, specifier: Str, ty: Str, promise: ObjId) {
    let base = from.map_or_else(|| vm.base_url(), |f| vm.modules[f as usize].url.clone());
    let path = Path::new(&base).parent().map(Path::to_path_buf).unwrap_or_default().join(specifier.to_string());
    match load(vm, &path, &ty) {
        Ok(id) => vm.finish_import(id, promise),
        Err(e) => vm.reject_promise(promise, e),
    }
}

fn decode(b: &[u8]) -> Str {
    let mut s = StrBuf::new();
    s.push_str(&String::from_utf8_lossy(b));
    s.finish()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = move || match args.first().map(String::as_str) {
        Some("--test262") if args.len() > 1 => test262(Path::new(&args[1]), &args[2..]),
        Some("-e") if args.len() > 1 => shell(&args[1], "", false),
        Some(f) => match std::fs::read(f) {
            Ok(t) => shell(&String::from_utf8_lossy(&t), f, f.ends_with(".mjs")),
            Err(e) => {
                eprintln!("{f}: {e}");
                1
            }
        },
        None => {
            eprintln!("usage: rustium-js FILE | -e CODE | --test262 DIR [FILTER…]");
            2
        }
    };
    let t = std::thread::Builder::new().stack_size(STACK).spawn(run).expect("no memory for a stack");
    std::process::exit(t.join().unwrap_or(101));
}

fn shell(text: &str, file: &str, module: bool) -> i32 {
    let mut vm = new_vm(true, std::env::var_os("STRESS").is_some());
    let r = if module {
        load(&mut vm, Path::new(file), &Str::empty()).and_then(|id| {
            vm.link_module(id)?;
            Ok(Value::Obj(vm.evaluate_module(id)))
        })
    } else {
        vm.run_script(text, file)
    };
    let mut code = 0;
    match r {
        Ok(v) if file.is_empty() => {
            vm.keep(v);
            println!("{}", vm.describe(v));
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("Uncaught {}", vm.error_text(e));
            code = 1;
        }
    }
    vm.run_jobs();
    for e in std::mem::take(&mut vm.uncaught) {
        eprintln!("Uncaught {}", vm.error_text(e));
        code = 1;
    }
    for p in std::mem::take(&mut vm.unhandled) {
        if let Kind::Promise(p) = &vm.heap[p].kind {
            let v = p.value;
            eprintln!("Uncaught (in promise) {}", vm.error_text(v));
            code = 1;
        }
    }
    code
}

// ---- test262 ----------------------------------------------------------

thread_local! {
    static CURRENT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the test that is about to end the program by asking for too much
/// memory.
struct Watched;
// SAFETY: passes everything on to the system's allocator.
unsafe impl std::alloc::GlobalAlloc for Watched {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        if l.size() > 6 << 30 {
            CURRENT.with(|c| eprintln!("{} wants {} bytes", c.borrow(), l.size()));
            return std::ptr::null_mut();
        }
        std::alloc::System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        std::alloc::System.dealloc(p, l)
    }
}
#[global_allocator]
static ALLOCATOR: Watched = Watched;

struct Suite {
    harness: HashMap<String, String>,
    stress: bool,
}

#[derive(Default)]
struct Meta {
    flags: Vec<String>,
    includes: Vec<String>,
    features: Vec<String>,
    negative: Option<(String, String)>,
}

/// The comment at the top of a test, in a small part of YAML.
fn metadata(text: &str) -> Meta {
    let mut m = Meta::default();
    let Some(y) = text.split_once("/*---").and_then(|t| t.1.split_once("---*/")).map(|t| t.0) else { return m };
    let (mut section, mut phase, mut kind) = (String::new(), String::new(), String::new());
    for line in y.lines() {
        let trimmed = line.trim();
        let mut value = trimmed;
        if !line.starts_with([' ', '-', '\t']) {
            let Some((k, v)) = trimmed.split_once(':') else { continue };
            section = k.into();
            value = v.trim();
        } else if section == "negative" {
            if let Some(v) = trimmed.strip_prefix("phase:") {
                phase = v.trim().into();
            } else if let Some(v) = trimmed.strip_prefix("type:") {
                kind = v.trim().into();
            }
            continue;
        }
        let list = value.trim_start_matches("- ").trim_matches(['[', ']']);
        let items = list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        match section.as_str() {
            "flags" => m.flags.extend(items),
            "includes" => m.includes.extend(items),
            "features" => m.features.extend(items),
            _ => {}
        }
    }
    if !phase.is_empty() {
        m.negative = Some((phase, kind));
    }
    m
}

/// What the threads of a test share, as test262 wants its agents.
#[derive(Default)]
struct Agents {
    reports: Mutex<std::collections::VecDeque<String>>,
    inboxes: Mutex<Vec<std::sync::mpsc::SyncSender<Memory>>>,
    /// Set once the test is over.
    done: std::sync::atomic::AtomicBool,
}
/// A shared buffer: its memory, length and maximum.
type Memory = (Arc<rustium_js::shared::Block>, usize, Option<usize>);

fn sleep_arg(vm: &mut Vm, _: Value, args: &[Value]) -> Res {
    let ms = vm.to_number(arg(args, 0))?.clamp(0.0, 10_000.0);
    std::thread::sleep(Duration::from_secs_f64(ms / 1000.0));
    Ok(Value::Undefined)
}
fn now(_: &mut Vm, _: Value, _: &[Value]) -> Res {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    Ok(Value::Num(START.elapsed().as_secs_f64() * 1000.0))
}
/// Makes `$262.agent` for the test, or for one of its other threads.
fn install_agent(vm: &mut Vm, o: ObjId, inner: bool) {
    let a = vm.new_object();
    vm.constant(o, "agent", a, 7);
    vm.method(a, "sleep", 1, sleep_arg);
    vm.method(a, "monotonicNow", 0, now);
    if inner {
        vm.method(a, "leaving", 0, |_, _, _| Ok(Value::Undefined));
        vm.method(a, "report", 1, |vm, _, args| {
            let s = vm.to_text(arg(args, 0))?;
            host(vm).agents.reports.lock().unwrap_or_else(|e| e.into_inner()).push_back(s);
            Ok(Value::Undefined)
        });
        vm.method(a, "receiveBroadcast", 1, |vm, _, args| {
            let Some(r) = host(vm).inbox.take() else { return Ok(Value::Undefined) };
            let Ok((block, len, max)) = r.recv_timeout(Duration::from_secs(10)) else { return Ok(Value::Undefined) };
            let b = vm.new_shared_buffer(block, len, max, false);
            vm.call(arg(args, 0), Value::Undefined, &[Value::Obj(b)])
        });
        return;
    }
    vm.method(a, "start", 1, |vm, _, args| {
        let code = vm.to_text(arg(args, 0))?;
        let agents = host(vm).agents.clone();
        // With no room for it, a broadcast waits until it is taken.
        let (give, take) = std::sync::mpsc::sync_channel(0);
        agents.inboxes.lock().unwrap_or_else(|e| e.into_inner()).push(give);
        let run = move || {
            let mut vm = new_vm(false, false);
            let h = host(&mut vm);
            (h.agents, h.inbox) = (agents, Some(take));
            h.deadline = Some(Instant::now() + Duration::from_secs(20));
            vm.hooks.tick = Some(|vm| {
                let h = host(vm);
                h.deadline.is_none_or(|d| Instant::now() < d) && !h.agents.done.load(Ordering::Relaxed)
            });
            let o = vm.new_object();
            let g = vm.global;
            vm.constant(g, "$262", o, 5);
            install_agent(&mut vm, o, true);
            let _ = vm.run_script(&code, "agent");
            finish(&mut vm);
        };
        drop(std::thread::Builder::new().stack_size(STACK_FOR_CODE + (1 << 20)).spawn(run));
        Ok(Value::Undefined)
    });
    vm.method(a, "broadcast", 1, |vm, _, args| {
        let Some((block, len, max, _)) = vm.shared_block(arg(args, 0)) else { return Err(vm.type_error("not shared")) };
        let to = host(vm).agents.inboxes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for t in to {
            drop(t.send((block.clone(), len, max)));
        }
        Ok(Value::Undefined)
    });
    vm.method(a, "getReport", 0, |vm, _, _| {
        let r = host(vm).agents.reports.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        Ok(r.map_or(Value::Null, |s| vm.new_str(s)))
    });
}
/// Runs jobs until nothing more can happen.
fn finish(vm: &mut Vm) {
    let me = std::thread::current();
    vm.wake.get_or_insert_with(|| Arc::new(move || me.unpark()));
    vm.run_jobs();
    while vm.is_waiting() && host(vm).deadline.is_none_or(|d| Instant::now() < d) {
        let next = vm.settle_waits();
        vm.run_jobs();
        if vm.is_waiting() {
            let left = next.map_or(Duration::from_millis(50), |t| t.saturating_duration_since(Instant::now()));
            std::thread::park_timeout(left.min(Duration::from_millis(50)));
        }
    }
}

fn install_262(vm: &mut Vm) {
    let o = vm.new_object();
    let g = vm.global;
    vm.constant(g, "$262", o, 5);
    vm.constant(o, "global", g, 7);
    install_agent(vm, o, false);
    vm.method(o, "evalScript", 1, |vm, _, args| {
        let s = vm.to_text(arg(args, 0))?;
        vm.run_script(&s, "evalScript")
    });
    vm.method(o, "gc", 0, |vm, _, _| {
        // Takes place at the next opportunity.
        vm.heap.ask_for_collection();
        Ok(Value::Undefined)
    });
    vm.method(o, "detachArrayBuffer", 1, |vm, _, args| {
        if let Value::Obj(b) = arg(args, 0) {
            if let Kind::Buffer(b) = &mut vm.heap[b].kind {
                b.data = None;
            }
        }
        Ok(Value::Null)
    });
    vm.method(o, "createRealm", 0, |vm, _, _| {
        let r = vm.new_realm(None);
        let before = vm.switch(r);
        install_262(vm);
        let k = vm.heap.key("$262");
        let made = vm.get(vm.global, k);
        vm.switch(before);
        made
    });
    let all = vm.new_native("", 0, |_, _, _| Ok(Value::Null));
    vm.undefined_like = Some(all);
    vm.permanent.push(Value::Obj(all));
    vm.constant(o, "IsHTMLDDA", all, 7);
}

/// Runs a test one way and tells what went wrong.
fn run_test(suite: &Suite, path: &Path, text: &str, m: &Meta, strict: bool) -> Result<(), String> {
    let has = |f: &str| m.flags.iter().any(|x| x == f);
    let mut vm = new_vm(false, suite.stress);
    host(&mut vm).deadline = Some(Instant::now() + Duration::from_secs(if suite.stress { 60 } else { 20 }));
    install_262(&mut vm);
    vm.can_block = !has("CanBlockIsFalse");
    vm.hooks.switched = Some(|vm, from| vm.host = vm.parked[from as usize].host.take());
    let mut harness: Vec<&str> = Vec::new();
    if !has("raw") {
        harness.extend(["assert.js", "sta.js"]);
        if has("async") {
            harness.push("doneprintHandle.js");
        }
        harness.extend(m.includes.iter().map(String::as_str));
    }
    for h in harness {
        let Some(t) = suite.harness.get(h) else { return Err(format!("no harness file {h}")) };
        if let Err(e) = vm.run_script(t, h) {
            return Err(format!("harness {h}: {}", vm.error_text(e)));
        }
    }
    let url = path.to_string_lossy().into_owned();
    // Errors from before anything runs are told apart from others.
    let mut phase = "parse";
    let mut result = if has("module") {
        load(&mut vm, path, &Str::empty())
            .and_then(|id| {
                phase = "resolution";
                vm.link_module(id)?;
                phase = "runtime";
                let p = vm.evaluate_module(id);
                vm.permanent.push(Value::Obj(p));
                vm.run_jobs();
                match &vm.heap[p].kind {
                    Kind::Promise(p) if p.state == rustium_js::heap::PromiseState::Rejected => Err(p.value),
                    _ => Ok(()),
                }
            })
    } else {
        let source = if strict { format!("\"use strict\";\n{text}") } else { text.to_string() };
        let source = Vm::new_source(&source, &url, 1);
        vm.compile_script(source).and_then(|f| {
            phase = "runtime";
            let this = Value::Obj(vm.global_this);
            vm.call(Value::Obj(f), this, &[]).map(drop)
        })
    };
    finish(&mut vm);
    host(&mut vm).agents.done.store(true, Ordering::Relaxed);
    if let (Ok(()), Some(&e)) = (&result, vm.uncaught.first()) {
        result = Err(e);
    }
    if let Some((want, kind)) = &m.negative {
        let Err(e) = result else { return Err(format!("no {kind} in phase {want}")) };
        let name = match e {
            Value::Obj(o) => {
                let k = vm.heap.key("constructor");
                let c = vm.get(o, k).unwrap_or_default();
                c.as_obj().map(|c| vm.function_name(c).to_string()).unwrap_or_default()
            }
            _ => vm.describe(e),
        };
        let phase = if want == "resolution" && phase == "parse" { "resolution" } else { phase };
        if name != *kind || phase != want {
            return Err(format!("{name} in phase {phase} instead of {kind} in phase {want}: {}", vm.error_text(e)));
        }
        return Ok(());
    }
    if let Err(e) = result {
        return Err(vm.error_text(e));
    }
    if has("async") {
        let out = &host(&mut vm).output;
        return match out.iter().find(|l| l.starts_with("Test262:AsyncTest")) {
            Some(l) if l == "Test262:AsyncTestComplete" => Ok(()),
            Some(l) => Err(l.clone()),
            None => Err("asynchronous test did not finish".into()),
        };
    }
    Ok(())
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(list) = std::fs::read_dir(dir) else { return };
    let mut list: Vec<_> = list.flatten().map(|e| e.path()).collect();
    list.sort();
    for p in list {
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|e| e == "js") && !p.to_string_lossy().contains("_FIXTURE") {
            out.push(p);
        }
    }
}

fn test262(root: &Path, filters: &[String]) -> i32 {
    std::panic::set_hook(Box::new(|_| {}));
    let mut harness = HashMap::new();
    for e in std::fs::read_dir(root.join("harness")).into_iter().flatten().flatten() {
        if let Ok(t) = std::fs::read_to_string(e.path()) {
            harness.insert(e.file_name().to_string_lossy().into_owned(), t);
        }
    }
    let suite = Arc::new(Suite { harness, stress: std::env::var_os("STRESS").is_some() });
    let tests = root.join("test");
    let mut files = Vec::new();
    collect(&tests, &mut files);
    let short = |p: &Path| p.strip_prefix(&tests).unwrap_or(p).to_string_lossy().replace('\\', "/");
    files.retain(|f| filters.is_empty() || filters.iter().any(|x| short(f).contains(x.as_str())));
    let files = Arc::new(files);
    let next = Arc::new(AtomicUsize::new(0));
    type Outcome = (usize, Result<bool, String>, Duration);
    let results: Arc<Mutex<Vec<Outcome>>> = Arc::default();
    let start = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers: Vec<_> = (0..threads)
        .map(|_| {
            let (suite, files, next, results) = (suite.clone(), files.clone(), next.clone(), results.clone());
            let work = move || loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { return };
                CURRENT.with(|c| *c.borrow_mut() = f.to_string_lossy().into_owned());
                let begin = Instant::now();
                let text = String::from_utf8_lossy(&std::fs::read(f).unwrap_or_default()).into_owned();
                let m = metadata(&text);
                let has = |x: &str| m.flags.iter().any(|f| f == x);
                let mut modes = vec![false, true];
                if has("raw") || has("module") || has("noStrict") {
                    modes = vec![false];
                } else if has("onlyStrict") {
                    modes = vec![true];
                }
                let mut r = Ok(true);


                for strict in modes {
                    let one = std::panic::catch_unwind(|| run_test(&suite, f, &text, &m, strict));
                    let one = one.unwrap_or_else(|e| {
                        let why = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string()));
                        Err(format!("PANIC {}", why.unwrap_or_default()))
                    });
                    if let Err(e) = one {
                        r = Err(format!("{}{e}", if strict { "(strict) " } else { "" }));
                        break;
                    }
                }
                results.lock().expect("no panics here").push((i, r, begin.elapsed()));
            };
            std::thread::Builder::new().stack_size(STACK).spawn(work).expect("no memory for a stack")
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    let mut results = std::mem::take(&mut *results.lock().expect("all threads are done"));
    results.sort_by_key(|r| r.0);
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut failures = String::new();
    let mut passed = 0;
    for (i, r, _) in &results {
        let name = short(&files[*i]);
        let group = name.split('/').take(2).collect::<Vec<_>>().join("/");
        let g = groups.entry(group).or_default();
        g.1 += 1;
        match r {
            Ok(_) => {
                g.0 += 1;
                passed += 1;
            }
            Err(e) => {
                let mut lines = e.lines();
                let first = lines.next().unwrap_or("");
                let place = lines.find(|l| l.contains(".js:") && !l.contains("assert.js") && !l.contains("sta.js")).unwrap_or("").trim();
                failures += &format!("{name}: {first} | {place}\n");
            }
        }
    }
    let out = std::env::var("FAILURES").unwrap_or("failures.txt".into());
    if let Err(e) = std::fs::write(&out, failures) {
        eprintln!("{out}: {e}");
    }
    for (g, (ok, all)) in &groups {
        if ok < all || filters.is_empty() {
            println!("{:6.1}%  {ok:5}/{all:<5} {g}", *ok as f64 * 100.0 / *all as f64);
        }
    }
    let mut slow: Vec<_> = results.iter().filter(|r| r.2 > Duration::from_secs(2)).collect();
    slow.sort_by_key(|r| std::cmp::Reverse(r.2));
    for (i, _, t) in slow.iter().take(10) {
        println!("slow: {:.1}s {}", t.as_secs_f64(), short(&files[*i]));
    }
    let all = results.len().max(1);
    println!("{passed}/{} passed ({:.2}%) in {:.1}s", results.len(), passed as f64 * 100.0 / all as f64, start.elapsed().as_secs_f64());
    (passed < results.len()) as i32
}
