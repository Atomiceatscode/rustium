//! What `boot/files.js` needs: files that pages may use, buckets of storage,
//! and questions to the user about files and colours. A native that fails
//! gives the name of the error as a text.

use super::*;
use crate::files::{self, Bucket, Path, Wrong};
use rustium_media::desk::{self, Choice, Pick};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The storage that databases, caches and files are looked for in now.
pub(super) fn storage(vm: &mut Vm) -> String {
    let id = js(vm).bucket;
    files::bucket_key(&core(vm).storage_place(), id)
}
fn place(vm: &mut Vm, args: &[Value], i: usize) -> Res<(u32, Path)> {
    let root = vm.to_uint32(arg(args, i))?;
    let l = vm.array_like(arg(args, i + 1))?;
    Ok((root, l.into_iter().map(|v| vm.to_text(v)).collect::<Res<Path>>()?))
}
fn list(vm: &mut Vm, l: impl IntoIterator<Item = String>) -> Res {
    let l: Vec<Value> = l.into_iter().map(|s| { let v = vm.new_str(s); vm.keep(v); v }).collect();
    Ok(Value::Obj(vm.new_array(l)))
}
fn told(vm: &mut Vm, r: Result<(), Wrong>) -> Res {
    match r {
        Ok(()) => Ok(Value::Undefined),
        Err(e) => string(vm, e),
    }
}
fn maybe(vm: &mut Vm, v: Value) -> Res<Option<f64>> {
    if v.is_nullish() { Ok(None) } else { vm.to_number(v).map(Some) }
}

pub(super) fn natives(vm: &mut Vm, o: ObjId) {
    const NATIVES: &[M] = &[
        // Says which bucket is meant until the next call; 0 is the usual one.
        M::Fn("useBucket", 1, |vm, _, args| {
            js(vm).bucket = vm.to_uint32(arg(args, 0))?;
            Ok(Value::Undefined)
        }),
        M::Fn("fsRoot", 0, |vm, _, _| {
            let (key, owner) = (storage(vm), core(vm).load);
            core(vm).files.set(owner);
            Ok(Value::Num(files::root_of(&key) as f64))
        }),
        // 0 if there is nothing, 1 for a file and 2 for a directory.
        M::Fn("fsKind", 2, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            Ok(Value::Num(files::kind(r, &p) as f64))
        }),
        // `fsOpen(root, path, whether a directory, whether to make it)`
        M::Fn("fsOpen", 4, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let r = files::open(r, &p, vm.truthy(arg(args, 2)), vm.truthy(arg(args, 3)));
            told(vm, r)
        }),
        // Names, each followed by `d` or `f`.
        M::Fn("fsList", 2, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            match files::list(r, &p) {
                Ok(l) => list(vm, l.into_iter().flat_map(|(n, d)| [n, if d { "d" } else { "f" }.to_string()])),
                Err(e) => string(vm, e),
            }
        }),
        // A buffer and the time of the last change.
        M::Fn("fsRead", 2, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            match files::read(r, &p) {
                Ok((b, time)) => {
                    let b = Value::Obj(vm.new_buffer(b.to_vec()));
                    vm.keep(b);
                    Ok(Value::Obj(vm.new_array(vec![b, Value::Num(time)])))
                }
                Err(e) => string(vm, e),
            }
        }),
        M::Fn("fsWrite", 3, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let r = files::write(r, &p, vm.view_bytes(arg(args, 2)).unwrap_or_default());
            told(vm, r)
        }),
        M::Fn("fsRemove", 3, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let r = files::remove(r, &p, vm.truthy(arg(args, 2)));
            told(vm, r)
        }),
        M::Fn("fsMove", 4, |vm, _, args| {
            let (a, b) = (place(vm, args, 0)?, place(vm, args, 2)?);
            told(vm, files::rename((a.0, &a.1), (b.0, &b.1)))
        }),
        // 0 if others keep it.
        M::Fn("fsLock", 3, |vm, _, args| {
            let ((r, p), mode) = (place(vm, args, 0)?, text(vm, args, 2)?);
            let owner = core(vm).load;
            core(vm).files.set(owner);
            Ok(Value::Num(files::lock(owner, r, p, mode) as f64))
        }),
        M::Fn("fsUnlock", 1, |vm, _, args| {
            files::unlock(vm.to_uint32(arg(args, 0))?);
            Ok(Value::Undefined)
        }),
        // `fsReadAt(root, path, position, length)` gives a buffer.
        M::Fn("fsReadAt", 4, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let (at, n) = (vm.to_number(arg(args, 2))? as usize, vm.to_number(arg(args, 3))? as usize);
            match files::read(r, &p) {
                Ok((b, _)) => {
                    let part = b.get(at..b.len().min(at.saturating_add(n))).unwrap_or(&[]).to_vec();
                    Ok(Value::Obj(vm.new_buffer(part)))
                }
                Err(e) => string(vm, e),
            }
        }),
        M::Fn("fsWriteAt", 4, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let at = vm.to_number(arg(args, 2))? as usize;
            let r = files::write_at(r, &p, at, &vm.view_bytes(arg(args, 3)).unwrap_or_default());
            told(vm, r)
        }),
        M::Fn("fsCut", 3, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            let n = vm.to_number(arg(args, 2))? as usize;
            told(vm, files::cut(r, &p, n))
        }),
        M::Fn("fsSize", 2, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            Ok(Value::Num(files::read(r, &p).map_or(0.0, |r| r.0.len() as f64)))
        }),
        // Where something of the computer is, or null for private files.
        M::Fn("fsFull", 2, |vm, _, args| {
            let (r, p) = place(vm, args, 0)?;
            files::full(r, &p).map_or(Ok(Value::Null), |s| string(vm, s))
        }),
        M::Fn("fsIsReal", 1, |vm, _, args| Ok(Value::Bool(files::is_real(vm.to_uint32(arg(args, 0))?)))),
        // Whether files may be changed. The second argument allows it.
        M::Fn("fsMayWrite", 2, |vm, _, args| {
            let r = vm.to_uint32(arg(args, 0))?;
            Ok(Value::Bool(files::may_write(r, vm.truthy(arg(args, 1)))))
        }),
        // `fsWatch(number, root, path, deep)` has a sink called with news.
        M::Fn("fsWatch", 4, |vm, _, args| {
            let (id, (r, p)) = (vm.to_uint32(arg(args, 0))?, place(vm, args, 1)?);
            let deep = vm.truthy(arg(args, 3));
            let core = core(vm);
            core.files.set(core.load);
            files::watch(id, core.load, r, p, deep, Box::new(capture::teller(core, id)));
            Ok(Value::Undefined)
        }),
        M::Fn("fsUnwatch", 1, |vm, _, args| {
            files::unwatch(core(vm).load, vm.to_uint32(arg(args, 0))?);
            Ok(Value::Undefined)
        }),
        // Kind, whether a directory or null, path, and old path or null of all
        // that happened.
        M::Fn("fsNews", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let mut out = Vec::new();
            for r in files::news(core(vm).load, id) {
                let kind = vm.new_str(r.kind);
                vm.keep(kind);
                let path = list(vm, r.path)?;
                vm.keep(path);
                let from = match r.from {
                    Some(f) => list(vm, f)?,
                    None => Value::Null,
                };
                vm.keep(from);
                out.extend([kind, r.dir.map_or(Value::Null, Value::Bool), path, from]);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        // An identifier for a number or text that looks random.
        M::Fn("uuidFor", 1, |vm, _, args| {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            text(vm, args, 0)?.hash(&mut h);
            string(vm, frames::uuid_of(h.finish()))
        }),
        // `bucketOpen(name, quota, persisted, expires)` gives its number.
        M::Fn("bucketOpen", 4, |vm, _, args| {
            let name = text(vm, args, 0)?;
            let new = Bucket { id: 0, quota: maybe(vm, arg(args, 1))?, persisted: vm.truthy(arg(args, 2)), expires: maybe(vm, arg(args, 3))? };
            Ok(Value::Num(files::open_bucket(&core(vm).storage_place(), &name, new).id as f64))
        }),
        M::Fn("bucketNames", 0, |vm, _, _| {
            let l = files::bucket_names(&core(vm).origin);
            list(vm, l)
        }),
        M::Fn("bucketDelete", 1, |vm, _, args| {
            let name = text(vm, args, 0)?;
            files::delete_bucket(&core(vm).storage_place(), &name);
            Ok(Value::Undefined)
        }),
        // Quota, whether it persists, and when it ends; null if it is gone.
        // The second argument sets the end.
        M::Fn("bucketState", 1, |vm, _, args| {
            let (id, end) = (vm.to_uint32(arg(args, 0))?, maybe(vm, arg(args, 1))?);
            let b = files::bucket(&core(vm).storage_place(), id, |b| b.expires = end.or(b.expires));
            let Some(b) = b else { return Ok(Value::Null) };
            let n = |v: Option<f64>| v.map_or(Value::Null, Value::Num);
            Ok(Value::Obj(vm.new_array(vec![n(b.quota), Value::Bool(b.persisted), n(b.expires)])))
        }),
        // `pickFiles(number, what, kinds, whether all, name, start)` asks the
        // user. Kinds are a name and endings each, all as one list with empty
        // texts between them. The answer is news.
        M::Fn("pickFiles", 6, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let what = match text(vm, args, 1)?.as_str() {
                "files" => Pick::Files,
                "folder" => Pick::Folder,
                "save" => Pick::Save,
                _ => Pick::File,
            };
            let kinds: Vec<String> = vm.array_like(arg(args, 2))?.into_iter().map(|v| vm.to_text(v)).collect::<Res<_>>()?;
            let kinds = kinds.split(|k| k == "\0").filter(|k| k.len() > 1).map(|k| (k[0].clone(), k[1..].to_vec())).collect();
            let start = text(vm, args, 5)?;
            let start = match start.as_str() {
                "" => None,
                "desktop" | "documents" | "downloads" | "music" | "pictures" | "videos" => std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(&start)),
                _ => Some(PathBuf::from(start)),
            };
            let c = Choice { what, kinds, all: vm.truthy(arg(args, 3)), name: text(vm, args, 4)?, start };
            let tell = capture::teller(core(vm), id);
            let answer = js(vm).picks.entry(id).or_default().clone();
            let work = move || {
                *answer.lock().unwrap_or_else(|e| e.into_inner()) = desk::pick(&c);
                tell();
            };
            let _ = std::thread::Builder::new().name("pick".into()).spawn(work);
            Ok(Value::Undefined)
        }),
        // Root, whether a directory, and name of each. The second argument
        // says whether they may be changed.
        M::Fn("pickedFiles", 2, |vm, _, args| {
            let (id, write) = (vm.to_uint32(arg(args, 0))?, vm.truthy(arg(args, 1)));
            let l = js(vm).picks.remove(&id).map(|a| std::mem::take(&mut *a.lock().unwrap_or_else(|e| e.into_inner()))).unwrap_or_default();
            let mut out = Vec::new();
            for p in l {
                let name = vm.new_str(p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned());
                vm.keep(name);
                let dir = rustium_gate::disk::state(&p).is_ok_and(|s| s.0);
                out.extend([Value::Num(files::adopt(p, write) as f64), Value::Bool(dir), name]);
            }
            Ok(Value::Obj(vm.new_array(out)))
        }),
        M::Fn("mimeOf", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            string(vm, rustium_net::mime_of_name(&s))
        }),
        // The endings of files of a kind, like `image/png` or `image/*`.
        M::Fn("endingsOf", 1, |vm, _, args| {
            let s = text(vm, args, 0)?;
            let l: Vec<String> = rustium_net::MIMES.iter().filter(|m| m.1 == s || s.strip_suffix('*').is_some_and(|s| m.1.starts_with(s))).map(|m| format!(".{}", m.0)).collect();
            list(vm, l)
        }),
        // Whether there is a user to ask.
        M::Fn("mayAsk", 0, |_, _, _| Ok(Value::Bool(!rustium_media::is_silent()))),
        // Asks for a colour in place of `#rrggbb`.
        M::Fn("pickColour", 2, |vm, _, args| {
            let (id, now) = (vm.to_uint32(arg(args, 0))?, text(vm, args, 1)?);
            let n = u32::from_str_radix(now.trim_start_matches('#'), 16).unwrap_or(0);
            let tell = capture::teller(core(vm), id);
            let answer = js(vm).colours.entry(id).or_default().clone();
            let work = move || {
                *answer.lock().unwrap_or_else(|e| e.into_inner()) = desk::colour([16, 8, 0].map(|s| (n >> s) as u8));
                tell();
            };
            let _ = std::thread::Builder::new().name("pick".into()).spawn(work);
            Ok(Value::Undefined)
        }),
        M::Fn("pickedColour", 1, |vm, _, args| {
            let id = vm.to_uint32(arg(args, 0))?;
            let c = js(vm).colours.remove(&id).and_then(|a| *a.lock().unwrap_or_else(|e| e.into_inner()));
            c.map_or(Ok(Value::Null), |[r, g, b]| string(vm, format!("#{r:02x}{g:02x}{b:02x}")))
        }),
    ];
    define(vm, o, "", NATIVES, None);
}
/// Answers that other threads wait for.
pub(super) type Answers<T> = HashMap<u32, Arc<Mutex<T>>>;
