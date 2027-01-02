//! What the boot code needs for audio contexts (`7-audio.js`).

use super::worker::{from_items, to_items};
use super::*;
use crate::post::Item;

/// Something has happened in an audio context.
pub(crate) fn audio_news(vm: &mut Vm, items: Vec<Item>) {
    enter(vm);
    let mark = vm.mark();
    // What was taken apart stays a list of its own.
    let list = from_items(vm, items);
    vm.keep(list);
    if let Err(e) = hosted(vm, "audio", &[list]) {
        report(vm, e);
    }
    checkpoint(vm);
    vm.release(mark);
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // `audio([what, …])` gives a list too.
        M::Fn("audio", 1, |vm, _, args| {
            let items = to_items(vm, arg(args, 0))?;
            js(vm).asked = true;
            let out = crate::audio::call(vm, items);
            Ok(from_items(vm, out))
        }),
        M::Fn("importModule", 1, |vm, _, args| {
            let url = text(vm, args, 0)?;
            let p = vm.new_promise();
            vm.keep(Value::Obj(p));
            crate::script::load_import(vm, url.as_str().into(), "".into(), p);
            Ok(Value::Obj(p))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
