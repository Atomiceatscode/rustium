// Files that pages can work with (https://fs.spec.whatwg.org/ and
// https://wicg.github.io/file-system-access/), buckets of storage
// (https://wicg.github.io/storage-buckets/) and what asks for files.
(function (N, global, T) {
'use strict';
const { setTimeout, Object, WeakMap, Map, TypeError, Promise, Symbol, Uint8Array, Number, Math, WritableStream, Blob, File, secret, SECRET, expose, extend, error, need, dictionary, call, usv, origin, captureSinks, newId, isPage, copies, blobBytes, encodeText, viewBytes, sequence } = T;
const { ArrayBuffer } = global;
const isWorker = !!global.DedicatedWorkerGlobalScope, isService = !!global.ServiceWorkerGlobalScope;
const states = new WeakMap(), out = {};
const own = (o, cls) => { const s = states.get(o); if (!s || !(o instanceof cls)) throw new TypeError('Illegal invocation'); return s; };
const TEXTS = {
  NotFoundError: 'A requested file or directory could not be found at the time an operation was processed.',
  TypeMismatchError: 'The path supplied exists, but was not an entry of requested type.',
  InvalidModificationError: 'The object can not be modified in this way.',
  NoModificationAllowedError: 'An attempt was made to modify an object where modifications are not allowed.',
  NotAllowedError: 'The request is not allowed by the user agent or the platform in the current context.',
  QuotaExceededError: 'The operation failed because it would cause the application to exceed its storage quota.',
  InvalidStateError: 'An operation that depends on state cached in an interface object was made but the state had changed since it was read from disk.',
};
const wrong = (name) => error(name, TEXTS[name]);
/** What a native gives, unless it is the name of an error. */
const good = (r) => { if (typeof r === 'string') throw wrong(r); return r; };
const enumOf = (v, all, what, type) => { v = `${v}`; if (!all.includes(v)) throw new TypeError(`${what}: The provided value '${v}' is not a valid enum value of type ${type}.`); return v; };

// ---- handles --------------------------------------------------------------

const newHandle = (root, path, dir, name = path[path.length - 1] ?? '') => {
  const h = new (dir ? FileSystemDirectoryHandle : FileSystemFileHandle)(SECRET);
  states.set(h, { root, path, dir, name });
  return h;
};
const isHandle = (o) => o instanceof FileSystemHandle && states.has(o);
/** The key to compare two entries with. */
const keyOf = (s) => N.fsFull(s.root, s.path)?.toLowerCase() ?? `${s.root}/${s.path.join('/')}`;
const checkName = (name, how) => {
  if (name === '' || name === '.' || name === '..' || /[\/\\]/.test(name)) throw new TypeError(`${how}: Name is not allowed.`);
  return name;
};
/** Keeps others from a file while something is done to it. */
const lock = (s, mode) => { const id = N.fsLock(s.root, s.path, mode); if (!id) throw wrong('NoModificationAllowedError'); return id; };
/** Asks the user something. */
const ask = async (text) => {
  const id = newId();
  const yes = await new Promise((f) => { captureSinks.set(id, () => f(N.consented(id))); N.consent(id, `${origin()} ${text}\n\nAllow that?`); });
  captureSinks.delete(id);
  return yes;
};
const wantWrite = async (s) => {
  if (N.fsMayWrite(s.root, false)) return true;
  if (isPage && N.activation() !== 2 || !await ask(`wants to change ${s.name || 'files'}.`)) return false;
  return N.fsMayWrite(s.root, true);
};
const modeOf = (o) => { o = dictionary(o, 'FileSystemHandlePermissionDescriptor'); return o.mode === undefined ? 'read' : enumOf(o.mode, ['read', 'readwrite'], "Failed to read the 'mode' property from 'FileSystemHandlePermissionDescriptor'", 'FileSystemPermissionMode'); };
/** Takes something away. */
async function take(s, deep) {
  const id = lock(s, 'whole');
  try {
    await Promise.resolve();
    if (!await wantWrite(s)) throw wrong('NotAllowedError');
    good(N.fsRemove(s.root, s.path, deep));
  } finally { N.fsUnlock(id); }
}

class FileSystemHandle {
  constructor(key = 0) { secret(key); }
  get kind() { return own(this, FileSystemHandle).dir ? 'directory' : 'file'; }
  get name() { return own(this, FileSystemHandle).name; }
  async isSameEntry(other) {
    const s = own(this, FileSystemHandle);
    need(arguments, 1, 'isSameEntry', 'FileSystemHandle');
    if (!isHandle(other)) throw new TypeError("Failed to execute 'isSameEntry' on 'FileSystemHandle': parameter 1 is not of type 'FileSystemHandle'.");
    const o = states.get(other);
    return s.dir === o.dir && keyOf(s) === keyOf(o);
  }
  async queryPermission(descriptor = undefined) {
    const s = own(this, FileSystemHandle);
    return modeOf(descriptor) === 'read' || N.fsMayWrite(s.root, false) ? 'granted' : 'prompt';
  }
  async requestPermission(descriptor = undefined) {
    const s = own(this, FileSystemHandle);
    if (modeOf(descriptor) === 'read' || N.fsMayWrite(s.root, false)) return 'granted';
    if (isPage && N.activation() !== 2) throw error('SecurityError', "Failed to execute 'requestPermission' on 'FileSystemHandle': User activation is required to request permissions.");
    return await wantWrite(s) ? 'granted' : 'denied';
  }
  async remove(options = undefined) {
    const s = own(this, FileSystemHandle);
    await take(s, !s.path.length || !!dictionary(options, 'FileSystemRemoveOptions').recursive);
  }
}
expose('FileSystemHandle', FileSystemHandle);

const siblings = (s) => { if (!s.path.length) throw wrong('InvalidModificationError'); return s.path.slice(0, -1); };
class FileSystemFileHandle extends FileSystemHandle {
  async getFile() {
    const s = own(this, FileSystemFileHandle), [bytes, time] = good(N.fsRead(s.root, s.path));
    const f = new File([bytes], s.name, { type: N.mimeOf(s.name), lastModified: time });
    sources.set(f, { root: s.root, path: s.path, time });
    return f;
  }
  async createWritable(options = undefined) {
    const s = own(this, FileSystemFileHandle), o = dictionary(options, 'FileSystemCreateWritableOptions'), keep = !!o.keepExistingData;
    const mode = o.mode === undefined ? 'siloed' : enumOf(o.mode, ['exclusive', 'siloed'], "Failed to execute 'createWritable' on 'FileSystemFileHandle': Failed to read the 'mode' property from 'FileSystemCreateWritableOptions'", 'FileSystemWritableFileStreamMode');
    const id = lock(s, mode);
    try {
      if (N.fsKind(s.root, s.path) !== 1) throw wrong('NotFoundError');
      if (!await wantWrite(s)) throw wrong('NotAllowedError');
      return newStream(s, id, mode, keep ? new Uint8Array(good(N.fsRead(s.root, s.path))[0]) : new Uint8Array(0));
    } catch (e) { N.fsUnlock(id); throw e; }
  }
  async move(parent, name = undefined) {
    const s = own(this, FileSystemFileHandle), how = "Failed to execute 'move' on 'FileSystemFileHandle'";
    need(arguments, 1, 'move', 'FileSystemFileHandle');
    let root = s.root, up;
    if (isHandle(parent)) {
      if (!states.get(parent).dir) throw new TypeError(`${how}: parameter 1 is not of type 'FileSystemDirectoryHandle'.`);
      ({ root, path: up } = states.get(parent));
      name = arguments.length > 1 ? checkName(usv(`${name}`), how) : s.name;
    } else {
      if (arguments.length > 1) throw new TypeError(`${how}: parameter 1 is not of type 'FileSystemDirectoryHandle'.`);
      name = checkName(usv(`${parent}`), how);
      up = siblings(s);
    }
    const to = { root, path: [...up, name] }, same = keyOf(to) === keyOf(s), ids = [lock(s, 'whole')];
    try {
      if (!same) ids.push(lock(to, 'whole'));
      await Promise.resolve();
      if (!await wantWrite(s)) throw wrong('NotAllowedError');
      good(N.fsMove(s.root, s.path, to.root, to.path));
      s.root = to.root; s.path = to.path; s.name = name;
    } finally { ids.forEach((i) => N.fsUnlock(i)); }
  }
}
expose('FileSystemFileHandle', FileSystemFileHandle);

async function inside(self, name, options, dir) {
  const s = own(self, FileSystemDirectoryHandle), method = dir ? 'getDirectoryHandle' : 'getFileHandle', how = `Failed to execute '${method}' on 'FileSystemDirectoryHandle'`;
  name = usv(`${name}`);
  const make = !!dictionary(options, dir ? 'FileSystemGetDirectoryOptions' : 'FileSystemGetFileOptions').create, path = [...s.path, checkName(name, how)];
  if (make && !N.fsMayWrite(s.root, false) && !N.fsKind(s.root, path) && !await wantWrite(s)) throw wrong('NotAllowedError');
  good(N.fsOpen(s.root, path, dir, make));
  return newHandle(s.root, path, dir);
}
const walks = new WeakMap(), walker = Object.create(Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype)));
const walk = (self, what) => { const it = Object.create(walker); walks.set(it, { s: own(self, FileSystemDirectoryHandle), what, list: null, at: 0, last: Promise.resolve() }); return it; };
extend(walker, {
  next() {
    const w = walks.get(this);
    if (!w) return Promise.reject(new TypeError('Illegal invocation'));
    const go = () => {
      if (w.done) return { value: undefined, done: true };
      const { s } = w;
      try { w.list ??= good(N.fsList(s.root, s.path)); } catch (e) { w.done = true; throw e; }
      if (w.at >= w.list.length) { w.done = true; return { value: undefined, done: true }; }
      const name = w.list[w.at], dir = w.list[w.at + 1] === 'd', h = w.what === 'keys' ? null : newHandle(s.root, [...s.path, name], dir);
      w.at += 2;
      return { value: w.what === 'keys' ? name : w.what === 'values' ? h : [name, h], done: false };
    };
    return w.last = w.last.then(go, go);
  },
});
Object.defineProperty(walker, Symbol.toStringTag, { value: 'FileSystemDirectoryHandle AsyncIterator', configurable: true });
class FileSystemDirectoryHandle extends FileSystemHandle {
  entries() { return walk(this, 'entries'); }
  async getDirectoryHandle(name, options = undefined) { need(arguments, 1, 'getDirectoryHandle', 'FileSystemDirectoryHandle'); return inside(this, name, options, true); }
  async getFileHandle(name, options = undefined) { need(arguments, 1, 'getFileHandle', 'FileSystemDirectoryHandle'); return inside(this, name, options, false); }
  keys() { return walk(this, 'keys'); }
  async removeEntry(name, options = undefined) {
    const s = own(this, FileSystemDirectoryHandle);
    need(arguments, 1, 'removeEntry', 'FileSystemDirectoryHandle');
    name = checkName(usv(`${name}`), "Failed to execute 'removeEntry' on 'FileSystemDirectoryHandle'");
    await take({ root: s.root, path: [...s.path, name], name }, !!dictionary(options, 'FileSystemRemoveOptions').recursive);
  }
  async resolve(possibleDescendant) {
    const s = own(this, FileSystemDirectoryHandle);
    need(arguments, 1, 'resolve', 'FileSystemDirectoryHandle');
    if (!isHandle(possibleDescendant)) throw new TypeError("Failed to execute 'resolve' on 'FileSystemDirectoryHandle': parameter 1 is not of type 'FileSystemHandle'.");
    const o = states.get(possibleDescendant), [a, b] = [s, o].map((x) => N.fsFull(x.root, x.path));
    if (a !== null && b !== null) return b.toLowerCase() === a.toLowerCase() ? [] : b.toLowerCase().startsWith(`${a.toLowerCase()}\\`) ? b.slice(a.length + 1).split('\\') : null;
    return s.root === o.root && s.path.every((p, i) => p === o.path[i]) ? o.path.slice(s.path.length) : null;
  }
  values() { return walk(this, 'values'); }
}
Object.defineProperty(FileSystemDirectoryHandle.prototype, Symbol.asyncIterator, { value: FileSystemDirectoryHandle.prototype.entries, writable: true, configurable: true });
expose('FileSystemDirectoryHandle', FileSystemDirectoryHandle);
for (const [cls, dir] of [[FileSystemFileHandle, false], [FileSystemDirectoryHandle, true]]) {
  copies(cls.name, (v) => v instanceof cls && states.has(v), (h, put) => { const s = states.get(h); for (const x of [origin(), s.root, s.path, s.name]) put(x); }, (get) => {
    const [from, root, path, name] = [get(), get(), get(), get()];
    if (from !== origin() || from === 'null') throw error('DataCloneError', 'A file handle can only be sent to the same origin.');
    return newHandle(root, path, dir, name);
  });
}

// ---- writing --------------------------------------------------------------

/** Where files came from, as they are gone once that is. */
const sources = new WeakMap();
const fileBytes = (b) => {
  const from = sources.get(b);
  if (from && good(N.fsRead(from.root, from.path))[1] !== from.time) throw error('NotReadableError', 'The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.');
  return blobBytes(b);
};
const { getWriter } = WritableStream.prototype, { write: writeOne, releaseLock } = global.WritableStreamDefaultWriter.prototype;
const params = (c) => {
  const how = "Failed to execute 'write' on 'UnderlyingSinkBase'";
  if (c === null || c === undefined) throw new TypeError(`${how}: Invalid params passed. write requires a non-null data`);
  if (typeof c !== 'object' && typeof c !== 'function' || ArrayBuffer.isView(c) || N.kind(c) === 'buffer' || c instanceof Blob) return { type: 'write', data: c };
  const { data, position, size, type } = c, number = (v) => v === undefined || v === null ? null : Math.max(Math.trunc(Number(v)) || 0, 0);
  if (type === undefined) throw new TypeError(`${how}: Failed to read the 'type' property from 'WriteParams': Required member is undefined.`);
  return { type: enumOf(type, ['write', 'seek', 'truncate'], `${how}: Failed to read the 'type' property from 'WriteParams'`, 'WriteCommandType'), data, position: number(position), size: number(size) };
};
const newStream = (file, id, mode, bytes) => {
  const st = { mode, at: 0 };
  // The bytes are kept with room to grow.
  let size = bytes.length;
  const resize = (n) => {
    if (n > bytes.length) { const b = new Uint8Array(Math.max(n, bytes.length * 2)); b.set(bytes.subarray(0, size)); bytes = b; }
    if (n < size) bytes.fill(0, n, size);
    size = n;
  };
  const over = () => { N.fsUnlock(id); };
  const { root, path } = file;
  const s = new FileSystemWritableFileStream(SECRET, {
    write(chunk) {
      try {
        const p = params(chunk), lacks = (what) => error('SyntaxError', `Failed to execute 'write' on 'UnderlyingSinkBase': Invalid params passed. ${p.type} requires a ${what} argument`);
        if (p.type === 'seek') { if (p.position === null) throw lacks('position'); st.at = p.position; return; }
        if (p.type === 'truncate') { if (p.size === null) throw lacks('size'); resize(p.size); if (st.at > size) st.at = size; return; }
        if (p.data === undefined) throw lacks('data');
        if (p.data === null) throw new TypeError("Failed to execute 'write' on 'UnderlyingSinkBase': Invalid params passed. write requires a non-null data");
        const { data } = p, b = data instanceof Blob ? fileBytes(data) : ArrayBuffer.isView(data) || N.kind(data) === 'buffer' ? viewBytes(data) : encodeText(`${data}`);
        const at = p.position ?? st.at;
        if (at + b.length > size) resize(at + b.length);
        bytes.set(b, at);
        st.at = at + b.length;
      } catch (e) { over(); throw e; }
    },
    close() { try { good(N.fsWrite(root, path, bytes.subarray(0, size))); } finally { over(); } },
    abort() { over(); },
  });
  states.set(s, st);
  return s;
};
const push = (self, chunk) => {
  const w = call(getWriter, self), p = call(writeOne, w, chunk);
  call(releaseLock, w);
  return p;
};
class FileSystemWritableFileStream extends WritableStream {
  constructor(key = 0, sink) { secret(key); super(sink); }
  get mode() { return own(this, FileSystemWritableFileStream).mode; }
  async seek(position) { own(this, FileSystemWritableFileStream); need(arguments, 1, 'seek', 'FileSystemWritableFileStream'); await push(this, { type: 'seek', position }); }
  async truncate(size) { own(this, FileSystemWritableFileStream); need(arguments, 1, 'truncate', 'FileSystemWritableFileStream'); await push(this, { type: 'truncate', size }); }
  async write(data) { own(this, FileSystemWritableFileStream); need(arguments, 1, 'write', 'FileSystemWritableFileStream'); await push(this, data); }
}
expose('FileSystemWritableFileStream', FileSystemWritableFileStream);

if (isWorker) {
  const open = (o, method) => { const s = own(o, FileSystemSyncAccessHandle); if (!s.id) throw error('InvalidStateError', `Failed to execute '${method}' on 'FileSystemSyncAccessHandle': The access handle was already closed`); return s; };
  const mayWrite = (s) => { if (s.mode === 'read-only') throw error('NoModificationAllowedError', 'Cannot write to an access handle in read-only mode'); };
  const whole = (v, what) => { const n = Math.trunc(Number(v)); if (!(n >= 0 && n <= Number.MAX_SAFE_INTEGER)) throw new TypeError(`${what}: Value is outside the 'unsigned long long' value range.`); return n; };
  const at = (s, o, method) => { o = dictionary(o, 'FileSystemReadWriteOptions'); return o.at === undefined ? s.at : whole(o.at, `Failed to execute '${method}' on 'FileSystemSyncAccessHandle': Failed to read the 'at' property from 'FileSystemReadWriteOptions'`); };
  class FileSystemSyncAccessHandle {
    constructor(key = 0) { secret(key); }
    get mode() { return own(this, FileSystemSyncAccessHandle).mode; }
    close() { const s = own(this, FileSystemSyncAccessHandle); if (s.id) N.fsUnlock(s.id); s.id = 0; }
    flush() { mayWrite(open(this, 'flush')); }
    getSize() { const s = open(this, 'getSize'); return N.fsSize(s.root, s.path); }
    read(buffer, options = undefined) {
      need(arguments, 1, 'read', 'FileSystemSyncAccessHandle');
      const to = viewBytes(buffer), s = open(this, 'read'), from = at(s, options, 'read'), b = new Uint8Array(good(N.fsReadAt(s.root, s.path, from, to.length)));
      to.set(b);
      s.at = from + b.length;
      return b.length;
    }
    truncate(newSize) {
      need(arguments, 1, 'truncate', 'FileSystemSyncAccessHandle');
      const n = whole(newSize, "Failed to execute 'truncate' on 'FileSystemSyncAccessHandle'"), s = open(this, 'truncate');
      mayWrite(s);
      good(N.fsCut(s.root, s.path, n));
      if (s.at > n) s.at = n;
    }
    write(buffer, options = undefined) {
      need(arguments, 1, 'write', 'FileSystemSyncAccessHandle');
      const b = viewBytes(buffer), s = open(this, 'write'), to = at(s, options, 'write');
      mayWrite(s);
      good(N.fsWriteAt(s.root, s.path, to, b));
      s.at = to + b.length;
      return b.length;
    }
  }
  expose('FileSystemSyncAccessHandle', FileSystemSyncAccessHandle);
  extend(FileSystemFileHandle.prototype, {
    async createSyncAccessHandle(options = undefined) {
      const s = own(this, FileSystemFileHandle), o = dictionary(options, 'FileSystemCreateSyncAccessHandleOptions');
      const mode = o.mode === undefined ? 'readwrite' : enumOf(o.mode, ['read-only', 'readwrite', 'readwrite-unsafe'], "Failed to execute 'createSyncAccessHandle' on 'FileSystemFileHandle': Failed to read the 'mode' property from 'FileSystemCreateSyncAccessHandleOptions'", 'FileSystemSyncAccessHandleMode');
      if (N.fsIsReal(s.root)) throw error('InvalidStateError', 'Access Handles may only be created on temporary file systems');
      if (N.fsKind(s.root, s.path) !== 1) throw wrong('NotFoundError');
      const h = new FileSystemSyncAccessHandle(SECRET);
      states.set(h, { root: s.root, path: s.path, mode, at: 0, id: lock(s, mode) });
      return h;
    },
  });
}

// ---- watching -------------------------------------------------------------

if (!isService) expose('FileSystemObserver', class FileSystemObserver {
  #f; #ids = [];
  constructor(callback) {
    need(arguments, 1, 'constructor', 'FileSystemObserver');
    if (typeof callback !== 'function') throw new TypeError("Failed to construct 'FileSystemObserver': parameter 1 is not of type 'Function'.");
    this.#f = callback;
  }
  disconnect() { for (const id of this.#ids.splice(0)) { captureSinks.delete(id); N.fsUnwatch(id); } }
  async observe(handle, options = undefined) {
    this.#f;
    need(arguments, 1, 'observe', 'FileSystemObserver');
    if (!isHandle(handle)) throw new TypeError("Failed to execute 'observe' on 'FileSystemObserver': parameter 1 is not of type 'FileSystemHandle'.");
    const { root, path, dir, name } = states.get(handle), deep = !!dictionary(options, 'FileSystemObserverObserveOptions').recursive, id = newId();
    if (N.fsKind(root, path) !== (dir ? 2 : 1)) throw wrong('NotFoundError');
    const at = newHandle(root, path, dir, name);
    captureSinks.set(id, () => {
      const l = N.fsNews(id), records = [];
      for (let i = 0; i < l.length; i += 4) records.push({ changedHandle: l[i + 1] === null ? null : newHandle(root, [...path, ...l[i + 2]], l[i + 1]), relativePathComponents: l[i + 2], relativePathMovedFrom: l[i + 3], root: at, type: l[i] });
      if (records.length) call(this.#f, undefined, records, this);
    });
    this.#ids.push(id);
    N.fsWatch(id, root, path, deep);
  }
});

out.getDirectory = async () => {
  if (origin() === 'null') throw error('SecurityError', 'Storage directory access is denied.');
  // Other browsers ask another process, so pages go on in the meantime.
  await new Promise((f) => setTimeout(f, 0));
  return newHandle(N.fsRoot(), [], true, '');
};

// ---- buckets --------------------------------------------------------------

const bucketName = (name, method) => {
  name = `${name}`;
  if (!N.isActive()) throw new TypeError(`Failed to execute '${method}' on 'StorageBucketManager': The document is not active.`);
  if (origin() === 'null') throw error('SecurityError', `Failed to execute '${method}' on 'StorageBucketManager': Access to Storage Buckets API is denied in this context.`);
  if (!/^[a-z0-9][a-z0-9_-]{0,63}$/.test(name)) throw new TypeError(`Failed to execute '${method}' on 'StorageBucketManager': The bucket name '${name}' is not a valid name.`);
  return name;
};
const live = (s) => { const b = N.bucketState(s.id); if (!b) throw error('UnknownError', 'Unknown error occurred while creating a bucket.'); return b; };
class StorageBucket {
  constructor(key = 0) { secret(key); }
  get name() { return own(this, StorageBucket).name; }
  get indexedDB() { const s = own(this, StorageBucket); return s.idb ??= T.newFactory(s.id); }
  get caches() { const s = own(this, StorageBucket); return s.caches ??= T.newCaches(s.id); }
  async estimate() {
    const s = own(this, StorageBucket), [quota] = live(s), [free, ...used] = T.inBucket(s.id, () => N.storageUse());
    const usageDetails = {};
    ['indexedDB', 'caches', 'serviceWorkerRegistrations', 'fileSystem'].forEach((n, i) => { if (used[i]) usageDetails[n] = used[i]; });
    return { quota: quota ?? Math.floor(free * 0.6), usage: used.reduce((a, b) => a + b, 0), usageDetails };
  }
  async expires() { return live(own(this, StorageBucket))[2]; }
  async getDirectory() {
    const s = own(this, StorageBucket);
    if (!N.bucketState(s.id)) throw error('InvalidStateError', 'The bucket was deleted.');
    return newHandle(T.inBucket(s.id, () => N.fsRoot()), [], true, '');
  }
  async persisted() { return live(own(this, StorageBucket))[1]; }
  async setExpires(expires) {
    const s = own(this, StorageBucket);
    need(arguments, 1, 'setExpires', 'StorageBucket');
    expires = Number(expires);
    if (!Number.isFinite(expires)) throw new TypeError("Failed to execute 'setExpires' on 'StorageBucket': The provided double value is non-finite.");
    live(s);
    N.bucketState(s.id, expires);
  }
}
if (isPage) extend(StorageBucket.prototype, { async persist() { return live(own(this, StorageBucket))[1]; } });
expose('StorageBucket', StorageBucket);
class StorageBucketManager {
  constructor(key = 0) { secret(key); }
  async delete(name) { own(this, StorageBucketManager); need(arguments, 1, 'delete', 'StorageBucketManager'); N.bucketDelete(bucketName(name, 'delete')); }
  async keys() { own(this, StorageBucketManager); bucketName('a', 'keys'); return N.bucketNames(); }
  async open(name, options = undefined) {
    own(this, StorageBucketManager);
    need(arguments, 1, 'open', 'StorageBucketManager');
    const o = dictionary(options, 'StorageBucketOptions'), how = "Failed to execute 'open' on 'StorageBucketManager'";
    let quota = null, expires = null;
    const persisted = !!o.persisted;
    if (o.quota !== undefined) {
      quota = Math.trunc(Number(o.quota));
      if (!(quota >= 0 && quota <= Number.MAX_SAFE_INTEGER)) throw new TypeError(`${how}: Failed to read the 'quota' property from 'StorageBucketOptions': Value is outside the 'unsigned long long' value range.`);
      if (!quota) throw new TypeError(`${how}: The bucket's quota cannot equal zero.`);
    }
    if (o.expires !== undefined) {
      expires = Number(o.expires);
      if (!Number.isFinite(expires)) throw new TypeError(`${how}: Failed to read the 'expires' property from 'StorageBucketOptions': The provided double value is non-finite.`);
      if (expires <= T.Date.now()) throw new TypeError(`${how}: The bucket's expiration cannot be in the past.`);
    }
    name = bucketName(name, 'open');
    const b = new StorageBucket(SECRET);
    states.set(b, { name, id: N.bucketOpen(name, quota, persisted, expires) });
    return b;
  }
}
expose('StorageBucketManager', StorageBucketManager);
out.buckets = new StorageBucketManager(SECRET);
states.set(out.buckets, {});
if (!isPage) return out;

// ---- asking for files -----------------------------------------------------

/** Lets the user pick files: root, whether a directory, and name of each. */
const pick = async (what, kinds, all, name, start, write) => {
  const id = newId();
  const l = await new Promise((f) => { captureSinks.set(id, () => f(N.pickedFiles(id, write))); N.pickFiles(id, what, kinds, all, name, start); });
  captureSinks.delete(id);
  const r = [];
  for (let i = 0; i < l.length; i += 3) r.push({ root: l[i], dir: l[i + 1], name: l[i + 2] });
  return r;
};
const MIME = /^[!#$%&'*+.^_`|~0-9a-z-]+\/[!#$%&'*+.^_`|~0-9a-z-]+$/i, lastPlaces = new Map();
/** Reads what all three say about where to begin, and which files are meant. */
const pickerOptions = (o, how, files) => {
  const r = { kinds: [], all: true, id: '', start: '' }, bad = (why) => new TypeError(`${how}: ${why}`);
  if (files) {
    r.all = !o.excludeAcceptAllOption;
    for (const t of o.types === undefined ? [] : sequence(o.types)) {
      const { accept, description } = dictionary(t, 'FilePickerAcceptType'), ends = [];
      if (accept !== undefined) for (const k of Object.keys(accept)) {
        if (!MIME.test(k)) throw bad(`Invalid type: ${k}`);
        const v = accept[k];
        for (const e of typeof v === 'string' ? [v] : sequence(v)) {
          const x = usv(`${e}`);
          if (x[0] !== '.') throw bad(`Extension '${x}' must start with '.'.`);
          if (x.length > 16) throw bad(`Extension '${x}' cannot be longer than 16.`);
          if (x.endsWith('.') || !/^[.a-zA-Z0-9+]+$/.test(x)) throw bad(`Extension '${x}' contains invalid characters.`);
          ends.push(x);
        }
      }
      if (ends.length) r.kinds.push(description === undefined ? '' : usv(`${description}`), ...ends, '\0');
    }
    if (!r.all && !r.kinds.length) throw bad('Need at least one accepted type');
  }
  if (o.id !== undefined) {
    r.id = `${o.id}`;
    if (!/^[a-zA-Z0-9_-]*$/.test(r.id)) throw bad('ID cannot contain invalid characters.');
    if (r.id.length > 32) throw bad('ID cannot be longer than 32.');
  }
  if (o.startIn !== undefined) {
    if (isHandle(o.startIn)) { const s = states.get(o.startIn); r.start = N.fsFull(s.root, s.path) ?? ''; if (!s.dir) r.start = r.start.replace(/\\[^\\]*$/, ''); }
    else r.start = enumOf(o.startIn, ['desktop', 'documents', 'downloads', 'music', 'pictures', 'videos'], `${how}: Failed to read the 'startIn' property from 'FilePickerOptions'`, 'WellKnownDirectory');
  }
  if (lastPlaces.has(r.id) && (r.id || !r.start)) r.start = lastPlaces.get(r.id);
  return r;
};
const mayPick = (method) => {
  const no = (why) => error('SecurityError', `Failed to execute '${method}' on 'Window': ${why}`);
  if (!N.isActive()) throw no('Must be handling a user gesture to show a file picker.');
  if (origin() === 'null') throw no("Sandboxed documents aren't allowed to show a file picker.");
  if ([...global.location.ancestorOrigins].some((o) => o !== global.origin)) throw no("Cross origin sub frames aren't allowed to show a file picker.");
  if (N.activation() !== 2) throw no('Must be handling a user gesture to show a file picker.');
};
/** The handles for what the user picks. */
const picked = async (method, o, files, what, write, name = '') => {
  const p = pickerOptions(o, `Failed to execute '${method}' on 'Window'`, files);
  mayPick(method);
  const l = await pick(what, p.kinds, p.all, name, p.start, write);
  if (!l.length) throw error('AbortError', `Failed to execute '${method}' on 'Window': The user aborted a request.`);
  lastPlaces.set(p.id, N.fsFull(l[0].root, []).replace(/\\[^\\]*$/, ''));
  return l.map((f) => newHandle(f.root, [], f.dir, f.name));
};
Object.assign(out, {
  async showDirectoryPicker(self, options) {
    T.windowOnly(self);
    const o = dictionary(options, 'DirectoryPickerOptions'), mode = modeOf(o);
    const [h] = await picked('showDirectoryPicker', o, false, 'folder', false), s = states.get(h);
    if (!await ask(`wants to see the files in ${s.name}.`) || mode === 'readwrite' && !(await ask(`wants to change the files in ${s.name}.`) && N.fsMayWrite(s.root, true))) throw error('AbortError', "Failed to execute 'showDirectoryPicker' on 'Window': The user aborted a request.");
    return h;
  },
  async showOpenFilePicker(self, options) {
    T.windowOnly(self);
    const o = dictionary(options, 'OpenFilePickerOptions');
    return picked('showOpenFilePicker', o, true, o.multiple ? 'files' : 'file', false);
  },
  async showSaveFilePicker(self, options) {
    T.windowOnly(self);
    const o = dictionary(options, 'SaveFilePickerOptions'), name = o.suggestedName;
    const [h] = await picked('showSaveFilePicker', o, true, 'save', true, name === undefined || name === null ? '' : usv(`${name}`)), s = states.get(h);
    // What was there is written over.
    if (N.fsWrite(s.root, [], new Uint8Array(0)) !== undefined) throw wrong('NoModificationAllowedError');
    return h;
  },
});

/** Has the user pick files for an input. */
const busy = new WeakMap();
out.pickFor = async (e) => {
  if (busy.has(e)) return;
  busy.set(e, true);
  try {
    if (e.type === 'color') {
      const id = newId(), old = e.value;
      const c = await new Promise((f) => { captureSinks.set(id, () => f(N.pickedColour(id))); N.pickColour(id, old); });
      captureSinks.delete(id);
      if (c === null || c === old) return;
      e.value = c;
    } else {
      const folder = e.hasAttribute('webkitdirectory'), ends = [], kinds = [];
      for (let a of e.accept.split(',')) {
        a = a.trim().toLowerCase();
        if (a[0] === '.') ends.push(a);
        else if (a.includes('/')) ends.push(...N.endingsOf(a));
      }
      if (ends.length) kinds.push('', ...ends, '\0');
      const l = await pick(folder ? 'folder' : e.multiple ? 'files' : 'file', kinds, true, '', '', false);
      if (!l.length) { if (N.mayAsk()) N.fire(e, 'cancel', true, false); return; }
      const files = [], add = (root, path, name, relative) => {
        const r = N.fsRead(root, path);
        if (typeof r !== 'string') files.push(T.fileAt(new File([r[0]], name, { type: N.mimeOf(name), lastModified: r[1] }), relative));
      };
      const dive = (root, path, from) => { const l = good(N.fsList(root, path)); for (let i = 0; i < l.length; i += 2) if (l[i + 1] === 'd') dive(root, [...path, l[i]], `${from}/${l[i]}`); else add(root, [...path, l[i]], l[i], `${from}/${l[i]}`); };
      for (const f of l) if (f.dir) dive(f.root, [], f.name); else add(f.root, [], f.name, '');
      T.setFiles(e, files);
    }
    N.fire(e, new T.Event('input', { bubbles: true, composed: true }));
    N.fire(e, 'change', true, false);
  } finally { busy.delete(e); }
};
return out;
})
