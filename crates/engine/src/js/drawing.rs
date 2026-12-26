//! The world of the scripts that draw images for styles (CSS Painting API).
//! It has a machine of its own, but on the thread of the page, which waits for
//! them when it paints.

use super::worker::{address, from_items, to_items};
use super::*;
use crate::core::{Cors, Markup};
use crate::fetcher::{Kind, Reply};
use crate::post::Item;
use crate::worker::Side;
use rustium_paint::{Bitmap, Wanted};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Drawing {
    world: Option<World>,
    /// In that world, what its page has to know.
    news: Vec<Vec<Item>>,
    /// Modules that are still being loaded.
    waiting: usize,
    /// This is that world.
    pub is_world: bool,
}
struct World {
    vm: Box<Vm>,
    replies: Receiver<Reply>,
}

impl Drawing {
    pub fn is_busy(&self) -> bool {
        self.waiting > 0
    }
}

fn begin(vm: &mut Vm, omits: bool) -> World {
    let page = address(vm);
    let owner = address(vm);
    let core_ = core(vm);
    let (tx, replies) = channel::<Reply>();
    // The page looks after what comes for the world.
    let env = crate::core::Shared::new(core_.env.fetcher.sharing(move |r| {
        let _ = tx.send(r);
        (page.deliver)(Reply { load: page.load, kind: Kind::Wake, result: Err(String::new()) });
    }));
    let load = env.new_load();
    let mut c = Core::new(load, &core_.source_url(), &Markup::html(""), true, core_.viewport, &env);
    while c.parse().is_some_and(|s| s != rustium_html::Step::Done) {}
    c.tasks.clear();
    c.after.clear();
    c.origin = core_.origin.clone();
    (c.rules, c.rules.sandbox) = (core_.rules.clone(), None);
    c.js.scripts.finish();
    c.js.scripts.module_cors = if omits { Cors::Omit } else { Cors::SameOrigin };
    let mut side = Side::service(0, Arc::new(AtomicBool::new(false)), owner);
    side.service = None;
    c.worker = Some(Box::new(side));
    c.drawing.is_world = true;
    let scale = c.viewport.scale;
    let mut vm = Box::new(Vm::new());
    vm.set_stack_size(crate::worker::STACK - (8 << 20));
    vm.host = Some(Box::new(c));
    install(&mut vm);
    if let Err(e) = hosted(&mut vm, "paintScope", &[Value::Num(scale as f64)]) {
        let e = vm.error_text(e);
        eprintln!("rustium: a paint worklet failed to start: {e}");
    }
    vm.release(0);
    World { vm, replies }
}

/// Gives the world what has come for it, lets it run, and tells the page what
/// it has to say.
pub(crate) fn tick(vm: &mut Vm) {
    let Some(mut w) = core(vm).drawing.world.take() else { return };
    while let Ok(r) = w.replies.try_recv() {
        w.vm.release(0);
        enter(&mut w.vm);
        crate::page::deliver(&mut w.vm, r);
    }
    super::tick(&mut w.vm);
    crate::worker::pass_on_messages(&mut w.vm);
    let news = std::mem::take(&mut core(&mut w.vm).drawing.news);
    core(vm).drawing.world = Some(w);
    for n in news {
        let word = |i: usize| match n.get(i) {
            Some(Item::Latin(b)) => b.iter().map(|&b| b as char).collect(),
            Some(Item::Text(t)) => String::from_utf16_lossy(t),
            _ => String::new(),
        };
        let core_ = core(vm);
        if word(0) == "painter" {
            let name: Rc<str> = word(1).into();
            core_.res.painters.insert(name, (2..n.len()).map(|i| word(i).into()).collect());
            core_.res.painted.clear();
            core_.canvas_changed = true;
            continue;
        }
        core_.drawing.waiting = core_.drawing.waiting.saturating_sub(1);
        let mark = vm.mark();
        let list = from_items(vm, n);
        vm.keep(list);
        if let Err(e) = hosted(vm, "paintLoaded", &[list]) {
            report(vm, e);
        }
        checkpoint(vm);
        vm.release(mark);
    }
}

impl Core {
    /// Has scripts draw what was missing in the last frame. Tells whether
    /// there is something new to show.
    pub(crate) fn draw_wanted(&mut self) -> bool {
        let wanted = std::mem::take(&mut self.res.wanted);
        let Some(mut w) = self.drawing.world.take() else { return false };
        if wanted.is_empty() {
            self.drawing.world = Some(w);
            return false;
        }
        if wanted.iter().any(|l| l.values.iter().any(|v| v.1.0.contains("url("))) {
            core(&mut w.vm).res.images = self.res.images.clone();
        }
        // Old pictures go once there are many.
        if self.res.painted.len() > 200 {
            let now = self.res.times;
            self.res.painted.retain(|_, p| p.1 + 1 >= now);
        }
        for l in wanted {
            let b = draw(&mut w.vm, &l);
            self.res.painted.insert(l.key, (b, self.res.times));
        }
        self.drawing.world = Some(w);
        true
    }
}

fn draw(vm: &mut Vm, l: &Wanted) -> Option<Rc<Bitmap>> {
    vm.release(0);
    enter(vm);
    let mut strings = |l: Vec<&str>| {
        let l = l.into_iter().map(|s| vm.new_str(s)).collect::<Vec<_>>();
        l.iter().for_each(|&v| vm.keep(v));
        let l = Value::Obj(vm.new_array(l));
        vm.keep(l);
        l
    };
    let arguments = strings(l.arguments.iter().map(|s| &**s).collect());
    let mut values = Vec::new();
    for (name, (value, items)) in &l.values {
        let mut one = vec![&**name, value];
        if let Some((kind, l)) = items {
            one.push(kind);
            one.extend(l.iter().map(|s| &**s));
        }
        values.push(strings(one));
    }
    let values = Value::Obj(vm.new_array(values));
    vm.keep(values);
    let name = vm.new_str(&*l.name);
    vm.keep(name);
    let num = |v: f32| Value::Num(v as f64);
    let out = hosted(vm, "paintRun", &[name, num(l.size.0.round()), num(l.size.1.round()), num(l.scale), arguments, values]);
    // What waits for something that has happened still counts.
    if let Ok(v) = out {
        vm.keep(v);
    }
    checkpoint(vm);
    let b = match out {
        Ok(v @ Value::Obj(_)) => canvas::picture_of(vm, v).map(|mut b| {
            b.size = l.size;
            Rc::new(b)
        }),
        Ok(_) => None,
        Err(e) => {
            report(vm, e);
            None
        }
    };
    crate::worker::pass_on_messages(vm);
    vm.release(0);
    b
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Loads a module into the world: its number, address, and whether
        // cookies stay away.
        M::Fn("paintModule", 3, |vm, _, args| {
            let (number, url, omits) = (arg(args, 0), text(vm, args, 1)?, vm.truthy(arg(args, 2)));
            let mut w = match core(vm).drawing.world.take() {
                Some(w) => w,
                None => begin(vm, omits),
            };
            let world = &mut *w.vm;
            world.release(0);
            enter(world);
            let url = world.new_str(url);
            world.keep(url);
            if let Err(e) = hosted(world, "paintAdd", &[number, url]) {
                report(world, e);
            }
            checkpoint(world);
            let page = address(vm);
            let core = core(vm);
            core.drawing.world = Some(w);
            core.drawing.waiting += 1;
            (page.deliver)(Reply { load: page.load, kind: Kind::Wake, result: Err(String::new()) });
            Ok(Value::Undefined)
        }),
        M::Fn("paintTell", 1, |vm, _, args| {
            let l = to_items(vm, arg(args, 0))?;
            core(vm).drawing.news.push(l);
            Ok(Value::Undefined)
        }),
        // The kind of an argument for a syntax, and its values.
        M::Fn("paintArgument", 2, |vm, _, args| {
            let (syntax, value) = (text(vm, args, 0)?, text(vm, args, 1)?);
            let Some((kind, l)) = rustium_css::cssom::painter_argument(&syntax, &value) else { return Ok(Value::Null) };
            let mut out = vec![vm.new_str(kind)];
            vm.keep(out[0]);
            for s in l {
                let s = vm.new_str(s);
                vm.keep(s);
                out.push(s);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("isSyntax", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            Ok(Value::Bool(rustium_css::cssom::is_syntax(&s)))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
