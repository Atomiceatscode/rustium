// ---- copying and messages ------------------------------------------------

// Values travel between worlds as flat lists of primitives and buffers, which
// `pack` makes and `unpack` reads. Every value starts with what it is.
const [PLAIN, AGAIN, BOX, DATE, REGEXP, BUFFER, VIEW, MAP, SET, ERROR, DOM_ERROR, ARRAY, OBJECT, HOSTED, SHARED] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
/** Classes of the platform that can be copied, and those that can be moved. */
const { copied, movable } = HOME;
/** A class whose part has not run yet. */
const lateCopy = (name) => { if (/^FileSystem/.test(name) && global.isSecureContext) filesPart(); else if (/^(Video|Audio|Encoded)/.test(name) && 'VideoFrame' in global) codecsPart(); else if (name === 'RTCCertificate') { if (N.isPage()) callsPart(); } else if (name === 'WebTransportError') { if (global.isSecureContext) carryPart(); } else if (/^RTC/.test(name) && 'RTCDataChannel' in global) throughPart(); return copied.find((c) => c.name === name); };
/** `first` is for classes whose base can be copied as well. */
function copies(name, is, write, read, first = false) { copied[first ? 'unshift' : 'push']({ name, is, write, read }); }
function moves(name, is, gone, write, read) { movable.push({ name, is, gone, write, read }); }
const T = { Map, Set, Date, RegExp, Object, Array, Error, EvalError: global.EvalError, RangeError, ReferenceError: global.ReferenceError, SyntaxError, TypeError, URIError: global.URIError };
const VIEWS = {};
for (const n of ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float16Array', 'Float32Array', 'Float64Array', 'BigInt64Array', 'BigUint64Array', 'DataView']) if (global[n]) VIEWS[n] = global[n];
const viewName = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag).get;
const isShared = (b) => Reflect.apply(Object.prototype.toString, b, []) === '[object SharedArrayBuffer]';
/** An object as errors about it call it. */
const described = (v) => { const kind = N.kind(v), s = N.describe(v); return kind === 'platform' || kind === 'node' || kind === 'object' && isPlatform(v) ? s.replace(/^#<(.*)>$/, '$1 object') : s; };
moves('ArrayBuffer', (v) => N.kind(v) === 'buffer' && !isShared(v), (b) => b.detached,
  (b, put) => { const max = b.resizable ? b.maxByteLength : null; put.raw(b.transferToFixedLength()); put.raw(max); },
  (raw) => grown(raw(), raw()));
const grown = (b, max) => { if (max === null) return b; const r = new ArrayBuffer(b.byteLength, { maxByteLength: max }); new Uint8Array(r).set(new Uint8Array(b)); return r; };

/** Takes a value apart. What is in `transfer` leaves this world. `how` names
 * the method for errors. */
function pack(value, transfer = [], how = "'structuredClone' on 'Window'") {
  const refuse = (why) => error('DataCloneError', `Failed to execute ${how}: ${why}`), cloneError = (what) => refuse(`${what} could not be cloned.`);
  const seen = new Map(), out = [transfer.length], ways = [];
  for (const t of transfer) {
    const way = movable.find((m) => m.is(t)) ?? homeOf(t).movable.find((m) => m.is(t));
    if (!way) throw refuse(`Value at index ${ways.length} does not have a transferable type.`);
    if (seen.has(t)) throw refuse(`${way.name} at index ${ways.length} is a duplicate of an earlier ${way.name}.`);
    seen.set(t, seen.size); ways.push(way);
  }
  const put = (v) => {
    if (v === null || typeof v !== 'object' && typeof v !== 'function') {
      if (typeof v === 'symbol') throw cloneError(N.describe(v));
      out.push(PLAIN, v);
      return;
    }
    const n = seen.get(v);
    if (n !== undefined) { out.push(AGAIN, n); return; }
    const kind = N.kind(v);
    if ((kind === 'object' || kind === 'error') && Object.getPrototypeOf(v) !== Object.prototype || kind === 'platform' || kind === 'proxy') {
      const c = copied.find((c) => c.is(v)) ?? homeOf(v).copied.find((c) => c.is(v));
      if (c) {
        // Modules are for those who are there, not for later.
        if (/^(WebAssembly\.(Module|Memory)|VideoFrame|AudioData|Encoded(Audio|Video)Chunk|RTCEncoded(Audio|Video)Frame)$/.test(c.name) && !/structuredClone|postMessage/.test(how)) throw refuse(`${/^([AE]|RTC)/.test(c.name) ? 'An' : 'A'} ${c.name} can not be serialized for storage.`);
        seen.set(v, seen.size); out.push(HOSTED, c.name); c.write(v, put); return; }
      if (kind === 'platform' || kind === 'object' && isPlatform(v)) {
        const m = movable.find((m) => m.is(v)) ?? homeOf(v).movable.find((m) => m.is(v));
        throw m ? refuse(`${/^[AO]/.test(m.name) ? 'An' : 'A'} ${m.name} could not be cloned because it was not transferred.`) : cloneError(described(v));
      }
    }
    seen.set(v, seen.size);
    switch (kind) {
      case 'box': if (typeof v.valueOf() === 'symbol') throw cloneError('Object(Symbol())'); out.push(BOX, N.unbox(v)); return;
      case 'date': out.push(DATE, N.unbox(v)); return;
      case 'regexp': out.push(REGEXP, v.source, v.flags); return;
      case 'buffer':
        if (isShared(v)) {
          if (!N.isIsolated()) throw refuse('SharedArrayBuffer transfer requires self.crossOriginIsolated.');
          if (!/structuredClone|postMessage/.test(how)) throw refuse('A SharedArrayBuffer can not be stored.');
          out.push(SHARED, agents(), v); return;
        }
        if (v.detached) throw refuse('An ArrayBuffer is detached and could not be cloned.');
        out.push(BUFFER, v, v.resizable ? v.maxByteLength : null);
        return;
      case 'view': {
        const name = v instanceof DataView ? 'DataView' : Reflect.apply(viewName, v, []), free = N.tracksLength(v);
        if (N.outOfBounds(v)) throw refuse('An ArrayBufferView is detached or out of bounds and could not be cloned.');
        const [at, n] = [v.byteOffset, name === 'DataView' ? v.byteLength : v.length];
        out.push(VIEW, name);
        put(v.buffer);
        out.push(at, free ? null : n);
        return;
      }
      case 'map': { const l = [...Map.prototype.entries.call(v)]; out.push(MAP, l.length); for (const [k, x] of l) { put(k); put(x); } return; }
      case 'set': { const l = [...Set.prototype.values.call(v)]; out.push(SET, l.length); for (const x of l) put(x); return; }
      case 'error': {
        const m = Object.getOwnPropertyDescriptor(v, 'message'), name = v.name;
        out.push(ERROR, ['EvalError', 'RangeError', 'ReferenceError', 'SyntaxError', 'TypeError', 'URIError'].includes(`${name}`) ? `${name}` : 'Error');
        out.push(m && 'value' in m ? `${m.value}` : undefined, `${v.stack}`, has(v, 'cause'));
        if (has(v, 'cause')) put(v.cause);
        return;
      }
      case 'array': case 'object': {
        const keys = Object.keys(v), at = out.push(kind === 'array' ? ARRAY : OBJECT, kind === 'array' ? v.length : 0, 0) - 1;
        let n = 0;
        for (const k of keys) if (has(v, k)) { const x = v[k]; n++; out.push(k); put(x); }
        out[at] = n;
        return;
      }
      default: throw cloneError(kind === 'function' ? `${v}`.slice(0, 200) : described(v));
    }
  };
  put.raw = (v) => { out.push(v); };
  put(value);
  transfer.forEach((t, i) => { if (ways[i].gone(t)) throw refuse(`${ways[i].name} at index ${i} is already detached.`); });
  const rest = out.splice(1);
  transfer.forEach((t, i) => { out.push(ways[i].name); ways[i].write(t, put); });
  for (const x of rest) out.push(x);
  return out;
}
/** Puts a value together again. Buffers are used as they are unless `keep`
 * is set. Gives the value and what was transferred. */
function unpack(list, keep = false) {
  let i = 0;
  const seen = [], raw = () => list[i++];
  const add = (v) => { seen.push(v); return v; };
  const get = () => {
    switch (raw()) {
      case PLAIN: return raw();
      case AGAIN: return seen[raw()];
      case BOX: return add(Object(raw()));
      case DATE: return add(new T.Date(raw()));
      case REGEXP: return add(new T.RegExp(raw(), raw()));
      case BUFFER: { const b = raw(), max = raw(); return add(max !== null ? grown(b, max) : keep ? b.slice() : b); }
      case SHARED: { const from = raw(), b = raw(); nearby(from, 'A SharedArrayBuffer'); return add(N.sameMemory(b)); }
      case VIEW: { const n = seen.push(null) - 1, name = raw(), b = get(), at = raw(), length = raw(); return seen[n] = new VIEWS[name](b, at, length ?? undefined); }
      case MAP: { const m = add(new T.Map()); for (let n = raw(); n--;) { const k = get(); m.set(k, get()); } return m; }
      case SET: { const s = add(new T.Set()); for (let n = raw(); n--;) s.add(get()); return s; }
      case ERROR: {
        const cls = T[raw()], m = raw(), e = add(m === undefined ? new cls() : new cls(m)), stack = raw();
        hide(e, 'stack', stack);
        if (raw()) hide(e, 'cause', get());
        return e;
      }
      case ARRAY: { const a = add(new T.Array(raw())); for (let n = raw(); n--;) { const k = raw(), v = get(); if (k in a) a[k] = v; else Object.defineProperty(a, k, { value: v, writable: true, enumerable: true, configurable: true }); } return a; }
      case OBJECT: { raw(); const o = add({}); for (let n = raw(); n--;) { const k = raw(), v = get(); if (k in o) Object.defineProperty(o, k, { value: v, writable: true, enumerable: true, configurable: true }); else o[k] = v; } return o; }
      case HOSTED: { const n = seen.push(null) - 1, name = raw(), c = copied.find((c) => c.name === name) ?? lateCopy(name); return seen[n] = c.read(get); }
    }
  };
  get.raw = raw;
  for (let n = raw(); n--;) { const name = raw(), way = () => movable.find((m) => m.name === name); seen.push((way() ?? (lateCopy(name), way())).read(raw, get)); }
  const moved = seen.slice();
  return [get(), moved];
}
const clone = (value, transfer = [], how = undefined) => unpack(pack(value, transfer, how), true)[0];
/** The objects that an argument of `postMessage` or the like says to move. */
function transfers(o, how) {
  if (o === undefined || o === null) return [];
  const fail = (why) => { throw new TypeError(`Failed to execute ${how}: ${why}`); };
  if (typeof o !== 'object' && !callable(o)) fail('Overload resolution failed.');
  const direct = callable(o[Symbol.iterator]), list = direct ? o : o.transfer, where = direct ? '' : "Failed to read the 'transfer' property from 'StructuredSerializeOptions': ";
  if (list === undefined) return [];
  if (list === null || typeof list !== 'object' && !callable(list) || !callable(list[Symbol.iterator])) fail(`${where}The provided value cannot be converted to a sequence.`);
  const all = [...list];
  if (all.some((x) => x === null || typeof x !== 'object' && !callable(x))) fail(`${where}Failed to convert value to 'object'.`);
  return all;
}
extend(global, {
  structuredClone(value, options = {}) {
    need(arguments, 1, 'structuredClone', 'Window');
    return clone(value, transfers(options, "'structuredClone' on 'Window'"));
  },
});
copies('Blob', (v) => v instanceof Blob && !(v instanceof File), (b, put) => { put(b.type); put.raw(join([blobBytes(b)]).buffer); }, (get) => new Blob(SECRET, { type: get(), bytes: new Uint8Array(get.raw()) }));
copies('File', (v) => v instanceof File, (f, put) => { put(f.type); put(f.name); put(f.lastModified); put.raw(join([blobBytes(f)]).buffer); },
  (get) => { const type = get(), name = get(), lastModified = get(); return new File([get.raw()], name, { type, lastModified }); });
copies('FileList', (v) => v instanceof FileList, (l, put) => put([...l]), (get) => newFileList(get()));
copies('DOMException', (v) => v instanceof DOMException, (e, put) => { put(e.message); put(e.name); put(`${e.stack}`); }, (get) => { const e = new DOMException(get(), get()); hide(e, 'stack', get()); return e; });

/** Documents and workers that could share memory. */
const agents = () => (global.SharedWorkerGlobalScope || global.ServiceWorkerGlobalScope ? 'shared ' : '') + N.cluster();
/** Refuses what comes from others than those. */
const nearby = (from, what) => {
  const here = agents(), [a, b] = [from, here].map((s) => s.replace('shared ', ''));
  // A key with 'keyed' in front is no address, so those are never of the same site.
  if (from !== here && ((a === from) !== (b === here) || !N.sameSite(a, b))) throw error('DataCloneError', `${what} can only be sent to the same agent cluster.`);
};
copies('WebAssembly.Memory', (v) => N.wasmShared(v) !== null, (m, put) => {
  if (!N.isIsolated()) throw error('DataCloneError', 'SharedArrayBuffer transfer requires self.crossOriginIsolated.');
  put.raw(agents()); for (const x of N.wasmShared(m)) put.raw(x);
}, (get) => { nearby(get.raw(), 'A WebAssembly.Memory'); return N.wasmMemory(get.raw(), get.raw()); });
copies('WebAssembly.Module', (v) => N.wasmBytes(v) !== null, (m, put) => { put.raw(agents()); put.raw(N.wasmBytes(m)); }, (get) => {
  const [from, bytes] = [get.raw(), get.raw()];
  nearby(from, 'A WebAssembly.Module');
  return N.wasmCompile(bytes, undefined, 'WebAssembly.Module()');
});

/** What handles the messages of a port or worker, by the number of its port. */
const mail = new Map();
register('mail', (id, list) => mail.get(id)?.(list));
/** Fires the event for a message that came in. */
function arrived(target, list, from = '', source = null) {
  let data, ports, kind = 'message';
  try {
    const [v, moved] = unpack(list);
    data = v; ports = moved.filter((x) => x instanceof MessagePort);
  } catch { kind = 'messageerror'; data = null; ports = []; }
  const opaque = from.startsWith('null'), e = N.message(kind, data, opaque ? 'null' : from, source, ports);
  if (from) senders.set(e, from);
  N.fire(target, e);
}
/** The origins of messages, with what tells opaque ones apart. */
const senders = new WeakMap();
class Origin {
  #key = N.newOrigin();
  static #of(key) { const o = new Origin(); o.#key = key; return o; }
  static #parse(url, base) {
    const p = N.url(url, base);
    return p && Origin.#of(p[ORIGIN] === 'null' ? N.newOrigin() : p[ORIGIN]);
  }
  static from(value) {
    need(arguments, 1, 'from', 'Origin');
    let o = null;
    if (typeof value === 'string') o = Origin.#parse(value);
    else if (value !== null && typeof value === 'object') {
      if (#key in value) o = Origin.#of(value.#key);
      else {
        const key = value === global ? N.originKey() : senders.get(value) ?? N.originKey(value);
        if (key) o = Origin.#of(key);
        else if (value instanceof URL) o = Origin.#parse(value.href);
        else if (global.HTMLAnchorElement) {
          const { HTMLAnchorElement: A, HTMLAreaElement: B, SVGAElement: S } = global;
          if ((value instanceof A || value instanceof B) && value.hasAttribute('href')) o = Origin.#parse(value.href);
          else if (value instanceof S && (value.hasAttribute('href') || value.hasAttributeNS('http://www.w3.org/1999/xlink', 'href'))) o = Origin.#parse(value.href.baseVal, value.baseURI);
        }
      }
    }
    if (!o) throw new TypeError("Failed to execute 'from' on 'Origin': The value has no origin.");
    return o;
  }
  get opaque() { return this.#key.startsWith('null'); }
  isSameOrigin(other) { need(arguments, 1, 'isSameOrigin', 'Origin'); return this.#key === Origin.#known(other); }
  isSameSite(other) {
    need(arguments, 1, 'isSameSite', 'Origin');
    const b = Origin.#known(other);
    return this.#key === b || !this.opaque && !b.startsWith('null') && N.sameSite(this.#key, b);
  }
  static #known(o) { if (o === null || typeof o !== 'object' || !(#key in o)) throw new TypeError("parameter 1 is not of type 'Origin'."); return o.#key; }
}
expose('Origin', Origin);
let portNumber, givePort;
class MessagePort extends EventTarget {
  #id;
  static { portNumber = (p) => p.#id; givePort = (p) => { const id = p.#id; mail.delete(id); p.#id = 0; N.portGive(id); return id; }; }
  constructor(key = 0, id = 0) {
    secret(key); super();
    this.#id = id;
    mail.set(id, (list) => {
      if (list) return arrived(this, list);
      mail.delete(id); this.#id = 0;
    });
  }
  postMessage(message, options = undefined) {
    need(arguments, 1, 'postMessage', 'MessagePort');
    const how = "'postMessage' on 'MessagePort'", t = transfers(options, how);
    if (t.includes(this)) throw error('DataCloneError', "Failed to execute 'postMessage' on 'MessagePort': Port at index " + t.indexOf(this) + ' contains the source port.');
    const list = pack(message, t, how);
    if (this.#id) N.portPost(this.#id, list);
  }
  start() { if (this.#id) N.portOpen(this.#id); }
  close() { const id = this.#id; if (id) { mail.delete(id); this.#id = 0; N.portClose(id); } }
}
moves('MessagePort', (v) => v instanceof MessagePort, (p) => !portNumber(p), (p, put) => put.raw(givePort(p)), (raw) => { const id = raw(); N.portTake(id); return new MessagePort(SECRET, id); });
N.handlers(MessagePort.prototype, ['message', 'messageerror']);
{
  // Setting the handler also opens the port.
  const d = Object.getOwnPropertyDescriptor(MessagePort.prototype, 'onmessage');
  extend(MessagePort.prototype, {
    get onmessage() { return Reflect.apply(d.get, this, []); },
    set onmessage(f) { Reflect.apply(d.set, this, [f]); this.start(); },
  });
}
expose('MessagePort', MessagePort);
class MessageChannel {
  #a; #b;
  constructor() { const [a, b] = N.ports(); this.#a = new MessagePort(SECRET, a); this.#b = new MessagePort(SECRET, b); }
  get port1() { return this.#a; }
  get port2() { return this.#b; }
}
expose('MessageChannel', MessageChannel);
class BroadcastChannel extends EventTarget {
  #name; #id;
  constructor(name) {
    need(arguments, 1, 'constructor', 'BroadcastChannel'); super();
    this.#name = usv(name); this.#id = N.channel(this.#name);
    mail.set(this.#id, (list) => list && arrived(this, list, origin()));
  }
  get name() { return this.#name; }
  postMessage(message) {
    need(arguments, 1, 'postMessage', 'BroadcastChannel');
    if (!this.#id) throw error('InvalidStateError', "Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed");
    N.portPost(this.#id, pack(message, [], "'postMessage' on 'BroadcastChannel'"));
  }
  close() { if (this.#id) { mail.delete(this.#id); N.portClose(this.#id); this.#id = 0; } }
}
N.handlers(BroadcastChannel.prototype, ['message', 'messageerror']);
expose('BroadcastChannel', BroadcastChannel);

// ---- observers -----------------------------------------------------------

const recordData = new WeakMap();
class MutationRecord {
  constructor(key = 0, row) { secret(key); recordData.set(this, row); }
  get type() { return recordData.get(this)[0]; } get target() { return recordData.get(this)[1]; }
  get addedNodes() { return recordData.get(this)[2]; } get removedNodes() { return recordData.get(this)[3]; }
  get previousSibling() { return recordData.get(this)[4]; } get nextSibling() { return recordData.get(this)[5]; }
  get attributeName() { return recordData.get(this)[6]; } get attributeNamespace() { return recordData.get(this)[7]; }
  get oldValue() { return recordData.get(this)[8]; }
}
expose('MutationRecord', MutationRecord);
let observerId = 0;
const mutationObservers = new Map();
class MutationObserver {
  #f; #id = 0;
  constructor(callback) {
    if (!callable(callback)) throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.");
    this.#f = callback; this.#id = ++observerId;
  }
  static { register('deliverMutations', (id) => { const o = mutationObservers.get(id); if (o) { const r = o.takeRecords(); if (r.length) call(o.#f, o, r, o); } }); }
  observe(target, options = {}) {
    if (!isA(target, 'Node')) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.");
    let { childList = false, attributes, characterData, subtree = false, attributeOldValue, characterDataOldValue, attributeFilter } = options ?? {};
    if (attributes === undefined) attributes = attributeOldValue !== undefined || attributeFilter !== undefined;
    if (characterData === undefined) characterData = characterDataOldValue !== undefined;
    const fail = (m) => { throw new TypeError(`Failed to execute 'observe' on 'MutationObserver': ${m}`); };
    if (!childList && !attributes && !characterData) fail("The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
    if (attributeOldValue && !attributes) fail("The options object may only set 'attributeOldValue' to true when 'attributes' is true or not present.");
    if (attributeFilter !== undefined && !attributes) fail("The options object may only set 'attributeFilter' when 'attributes' is true or not present.");
    if (characterDataOldValue && !characterData) fail("The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present.");
    const bits = [childList, attributes, characterData, subtree, attributeOldValue, characterDataOldValue].reduce((n, b, i) => n | (b ? 1 << i : 0), 0);
    mutationObservers.set(this.#id, this);
    N.observe(this.#id, target, bits, attributeFilter === undefined ? null : sequence(attributeFilter).map(String));
  }
  disconnect() { N.disconnect(this.#id); mutationObservers.delete(this.#id); }
  takeRecords() { return N.takeRecords(this.#id).map((r) => new MutationRecord(SECRET, r)); }
}
expose('MutationObserver', MutationObserver, { alias: ['WebKitMutationObserver'] });

const layoutWatchers = new Set();
function watchLayout(o) { layoutWatchers.add(o); N.watchLayout(); }
const fields = (cls, names) => {
  const data = new WeakMap();
  const members = {};
  for (const n of names) Object.defineProperty(members, n, Object.getOwnPropertyDescriptor({ get [n]() { const d = data.get(this); if (!d) throw new TypeError('Illegal invocation'); return d[n]; } }, n));
  extend(cls.prototype, members);
  return (o, d) => { data.set(o, d); return o; };
};
class IntersectionObserverEntry { constructor(key) { if (key !== SECRET) throw new TypeError("Failed to construct 'IntersectionObserverEntry': Illegal constructor"); } }
const entryFields = fields(IntersectionObserverEntry, ['time', 'target', 'rootBounds', 'boundingClientRect', 'intersectionRect', 'isIntersecting', 'intersectionRatio', 'isVisible']);
expose('IntersectionObserverEntry', IntersectionObserverEntry);
class IntersectionObserver {
  #f; #root; #margins; #scrolls; #thresholds; #targets = new Map(); #records = []; #delay; #sight; #timer = 0;
  constructor(callback, options = {}) {
    const fail = (m) => { throw new TypeError(`Failed to construct 'IntersectionObserver': ${m}`); };
    if (!callable(callback)) fail("parameter 1 is not of type 'Function'.");
    options ??= {};
    if (typeof options !== 'object' && typeof options !== 'function') fail("The provided value is not of type 'IntersectionObserverInit'.");
    const { delay, root, rootMargin, scrollMargin, threshold, trackVisibility } = options;
    this.#f = callback;
    this.#root = root ?? null;
    if (this.#root && !(N.nodeKind(this.#root) % 8)) fail("Failed to read the 'root' property from 'IntersectionObserverInit': The provided value is not of type '(Document or Element)'.");
    this.#margins = IntersectionObserver.#margin(rootMargin, 'rootMargin');
    this.#scrolls = IntersectionObserver.#margin(scrollMargin, 'scrollMargin');
    const t = threshold !== null && typeof threshold === 'object' ? [...threshold].map(Number) : [Number(threshold ?? 0)];
    if (!t.every(isFinite)) fail("Failed to read the 'threshold' property from 'IntersectionObserverInit': The provided double value is non-finite.");
    this.#thresholds = Object.freeze((t.length ? t : [0]).map(Math.fround).sort((a, b) => a - b));
    if (this.#thresholds.some((x) => x < 0 || x > 1)) throw new RangeError("Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1");
    this.#delay = Number(delay ?? 0) | 0;
    this.#sight = !!trackVisibility;
    if (this.#sight && this.#delay < 100) throw error('NotSupportedError', "Failed to construct 'IntersectionObserver': To enable the 'trackVisibility' option, you must also use a 'delay' option with a value of at least 100.");
  }
  /** Reads margins: numbers for pixels, strings for percentages. */
  static #margin(text, name) {
    const UNITS = { px: 1, cm: 96 / 2.54, mm: 96 / 25.4, q: 96 / 101.6, in: 96, pt: 4 / 3, pc: 16 };
    const l = `${text ?? ''}`.replace(/\/\*[^]*?\*\//g, ' ').trim().split(/\s+/).filter(Boolean).map((x) => {
      const m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(px|cm|mm|q|in|pt|pc|%)$/i.exec(x);
      if (!m) return null;
      return m[2] === '%' ? `${Number(m[1])}%` : Math.floor(m[1] * UNITS[m[2].toLowerCase()]) + 0;
    });
    if (l.length > 4 || l.includes(null)) throw error('SyntaxError', `Failed to construct 'IntersectionObserver': ${name} must be specified in absolute length units or percent.`);
    const [a = 0, b = a, c = a, d = b] = l;
    return [a, b, c, d];
  }
  static #text(l) { return l.map((x) => typeof x === 'string' ? x : `${x}px`).join(' '); }
  get root() { return this.#root; }
  get rootMargin() { return IntersectionObserver.#text(this.#margins); }
  get scrollMargin() { return IntersectionObserver.#text(this.#scrolls); }
  get thresholds() { return Object.freeze([...this.#thresholds]); }
  get delay() { return this.#delay; }
  get trackVisibility() { return this.#sight; }
  observe(target) {
    if (N.nodeKind(target) !== 1) throw new TypeError("Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.");
    if (this.#targets.has(target)) return;
    this.#targets.set(target, { at: -1, plain: false, time: -Infinity, cost: 0 });
    watchLayout(this);
  }
  unobserve(target) {
    if (N.nodeKind(target) !== 1) throw new TypeError("Failed to execute 'unobserve' on 'IntersectionObserver': parameter 1 is not of type 'Element'.");
    this.#targets.delete(target);
    if (!this.#targets.size) layoutWatchers.delete(this);
  }
  disconnect() { this.#targets.clear(); layoutWatchers.delete(this); }
  takeRecords() { return this.#records.splice(0); }
  static check(o, time) {
    for (const [target, last] of o.#targets) {
      const wait = last.time + Math.max(o.#delay, last.cost) - time;
      if (o.#delay > 0 && wait > 0) {
        if (!o.#timer) o.#timer = setTimeout(() => { o.#timer = 0; if (o.#targets.size) watchLayout(o); }, Math.ceil(wait));
        continue;
      }
      last.time = time;
      const from = o.#sight ? N.now() : 0;
      const found = N.intersection(target, o.#root, o.#margins, o.#scrolls, o.#sight);
      // Seeing whether something is over it takes long in large pages, so it
      // is done less often there.
      if (o.#sight) last.cost = Math.min((N.now() - from) * 30, 1000);
      if (!found) continue;
      const [meet, exact, box, rootBounds, seen, plain] = found;
      const ratio = Math.fround(exact);
      let at = 0;
      if (meet) { at = o.#thresholds.findIndex((t) => t > ratio); if (at < 0) at = o.#thresholds.length; }
      const isVisible = plain && at > 0;
      if (at === last.at && isVisible === last.plain) continue;
      last.at = at;
      last.plain = isVisible;
      o.#records.push(entryFields(new IntersectionObserverEntry(SECRET), { time, target, rootBounds, boundingClientRect: box, intersectionRect: seen, isIntersecting: at > 0, intersectionRatio: exact, isVisible }));
    }
    if (o.#records.length) timedCall('IntersectionObserverCallback', o.#f, o, o.takeRecords(), o);
  }
}
const checkIntersections = IntersectionObserver.check;
delete IntersectionObserver.check;
expose('IntersectionObserver', IntersectionObserver);

class ResizeObserverSize { constructor(key = 0) { secret(key); } }
const sizeFields = fields(ResizeObserverSize, ['inlineSize', 'blockSize']);
expose('ResizeObserverSize', ResizeObserverSize);
class ResizeObserverEntry { constructor(key = 0) { secret(key); } }
const resizeFields = fields(ResizeObserverEntry, ['target', 'contentRect', 'borderBoxSize', 'contentBoxSize', 'devicePixelContentBoxSize']);
expose('ResizeObserverEntry', ResizeObserverEntry);
class ResizeObserver {
  #f; #targets = new Map();
  constructor(callback) {
    if (!callable(callback)) throw new TypeError("Failed to construct 'ResizeObserver': parameter 1 is not of type 'Function'.");
    this.#f = callback;
  }
  observe(target, options = {}) {
    if (!isA(target, 'Element')) throw new TypeError("Failed to execute 'observe' on 'ResizeObserver': parameter 1 is not of type 'Element'.");
    const box = options?.box === undefined ? 'content-box' : `${options.box}`;
    if (!['border-box', 'content-box', 'device-pixel-content-box'].includes(box)) {
      throw new TypeError(`Failed to execute 'observe' on 'ResizeObserver': Failed to read the 'box' property from 'ResizeObserverOptions': The provided value '${box}' is not a valid enum value of type ResizeObserverBoxOptions.`);
    }
    if (this.#targets.get(target)?.box === box) return;
    this.#targets.delete(target);
    this.#targets.set(target, { box, w: -1, h: -1 });
    watchLayout(this);
  }
  unobserve(target) {
    if (!isA(target, 'Element')) throw new TypeError("Failed to execute 'unobserve' on 'ResizeObserver': parameter 1 is not of type 'Element'.");
    this.#targets.delete(target); if (!this.#targets.size) layoutWatchers.delete(this);
  }
  disconnect() { this.#targets.clear(); layoutWatchers.delete(this); }
  /** The targets below a depth whose size has changed, and the depth of the highest one. */
  static gather(o, above) {
    const active = [];
    let top = Infinity, missed = false;
    for (const [target, last] of o.#targets) {
      const now = sizesOf(target);
      if (!now) continue;
      const [nw, nh] = last.box === 'border-box' ? now.border : last.box === 'content-box' ? now.content : now.pixels;
      if (nw === last.w && nh === last.h) continue;
      if (last.w === -1 && nw === 0 && nh === 0 && !target.isConnected) { last.w = last.h = 0; continue; }
      const depth = depthOf(target);
      if (depth <= above) { missed = true; continue; }
      top = Math.min(top, depth);
      active.push([target, last, now, nw, nh]);
    }
    return { o, active, top, missed };
  }
  static deliver({ o, active }) {
    const size = ([inlineSize, blockSize]) => Object.freeze([sizeFields(new ResizeObserverSize(SECRET), { inlineSize, blockSize })]);
    const entries = active.map(([target, last, now, w, h]) => {
      last.w = w; last.h = h;
      return resizeFields(new ResizeObserverEntry(SECRET), {
        target, contentRect: new global.DOMRectReadOnly(...now.rect),
        borderBoxSize: size(now.border), contentBoxSize: size(now.content), devicePixelContentBoxSize: size(now.pixels),
      });
    });
    try { timedCall('ResizeObserverCallback', o.#f, o, entries, o); } catch (e) { N.reportFor(o.#f, e); }
  }
}
/** The sizes of an element's boxes, along its own lines and across them. */
function sizesOf(target) {
  const boxes = N.boxes(target);
  if (!boxes) return null;
  let [left, top, w, h, bw, bh, zoom, upright] = boxes;
  const k = N.viewport()[2] * zoom, drawn = global.SVGGraphicsElement;
  if (drawn && target instanceof drawn && !(bw || bh) && target.isConnected && (target.localName !== 'svg' || target.ownerSVGElement)) {
    const b = Reflect.apply(boundsOf, target, []);
    [left, top, w, h, upright] = [0, 0, b.width, b.height, false];
    [bw, bh] = [w, h];
  } else {
    [left, top, w, h, bw, bh] = [left, top, w, h, bw, bh].map((v) => v / zoom);
  }
  const turned = (a, b) => upright ? [b, a] : [a, b];
  return { rect: [left, top, w, h], border: turned(bw, bh), content: turned(w, h), pixels: turned(Math.round(w * k), Math.round(h * k)) };
}
const boundsOf = function () { return this.getBBox(); };
function depthOf(e) {
  let depth = 0;
  for (let p = e; p; p = p.assignedSlot ?? p.parentNode ?? p.host) depth++;
  return depth;
}
const { gather: gatherSizes, deliver: deliverSizes } = ResizeObserver;
delete ResizeObserver.gather; delete ResizeObserver.deliver;
/** Tells of new sizes, each time only of what lies deeper than before. */
function checkSizes() {
  for (let above = -1; ;) {
    const all = [...layoutWatchers].filter((o) => o instanceof ResizeObserver).map((o) => gatherSizes(o, above));
    const active = all.filter((g) => g.active.length);
    if (!active.length) {
      if (all.some((g) => g.missed)) { N.reportAs('ResizeObserver loop completed with undelivered notifications.', global.location?.href ?? '', 0, 0); N.watchLayout(); }
      return;
    }
    above = Math.min(...active.map((g) => g.top));
    active.forEach(deliverSizes);
  }
}
expose('ResizeObserver', ResizeObserver);

class MediaQueryList extends EventTarget {
  #query; #last; #id = MediaQueryList.#count++;
  static #count = 0;
  constructor(key = 0, query) { secret(key); super(); this.#query = query; this.#last = N.matchMedia(query); }
  get media() { return N.mediaText(this.#query); }
  get matches() { return N.matchMedia(this.#query); }
  addListener(f) { this.#query; need(arguments, 1, 'addListener', 'MediaQueryList'); if (f) this.addEventListener('change', f); }
  removeListener(f) { this.#query; need(arguments, 1, 'removeListener', 'MediaQueryList'); if (f) this.removeEventListener('change', f); }
  addEventListener(...a) { watchLayout(this); return super.addEventListener(...a); }
  static order(a, b) { return a.#id - b.#id; }
  static check(o) {
    const now = o.matches;
    if (now === o.#last) return;
    o.#last = now;
    N.fire(o, new global.MediaQueryListEvent('change', { media: o.media, matches: now }));
  }
}
const checkMedia = MediaQueryList.check, mediaOrder = MediaQueryList.order;
delete MediaQueryList.check; delete MediaQueryList.order;
N.handlers(MediaQueryList.prototype, ['change']);
{
  const d = Object.getOwnPropertyDescriptor(MediaQueryList.prototype, 'onchange');
  extend(MediaQueryList.prototype, { get onchange() { return Reflect.apply(d.get, this, []); }, set onchange(f) { watchLayout(this); Reflect.apply(d.set, this, [f]); } });
}
expose('MediaQueryList', MediaQueryList);

// Whether the contents of elements with content-visibility are left out.
register('skippingChanged', (target, skipped) => {
  N.fire(target, new global.ContentVisibilityAutoStateChangeEvent('contentvisibilityautostatechange', { skipped, bubbles: true }));
});

register('layoutChanged', (time) => {
  const all = [...layoutWatchers];
  for (const o of all.filter((o) => o instanceof MediaQueryList).sort(mediaOrder)) checkMedia(o);
  if (all.includes(pageFonts)) checkFonts(pageFonts);
  checkSizes();
  for (const o of all) if (o instanceof IntersectionObserver) checkIntersections(o, time);
});

class IdleDeadline {
  #end;
  constructor(key = 0) { secret(key); this.#end = N.now() + 40; }
  get didTimeout() { return false; }
  timeRemaining() { return Math.max(0, this.#end - N.now()); }
}
expose('IdleDeadline', IdleDeadline);
register('idleDeadline', () => new IdleDeadline(SECRET));

// ---- style sheets --------------------------------------------------------

/** Splits CSS into rules: [prelude, block or null], without comments. */
function splitRules(css) {
  const out = [];
  let start = 0, i = 0;
  const n = css.length;
  const skipString = (q) => { i++; while (i < n && css[i] !== q) i += css[i] === '\\' ? 2 : 1; i++; };
  const skip = () => {
    const c = css[i];
    if (c === '"' || c === "'") return skipString(c);
    if (c === '\\') { i += 2; return; }
    if (c === '/' && css[i + 1] === '*') { const e = css.indexOf('*/', i + 2); i = e < 0 ? n : e + 2; return; }
    i++;
  };
  let prelude = '';
  const add = (body) => { const p = strip(prelude); if (p) out.push([p, body]); prelude = ''; };
  while (i < n) {
    const c = css[i];
    if (c === '{') {
      const from = ++i;
      let depth = 1;
      while (i < n) { if (css[i] === '{') depth++; else if (css[i] === '}' && --depth === 0) break; skip(); }
      add(css.slice(from, i)); i++;
    } else if (c === '(' || c === '[') {
      const from = i;
      let depth = 0;
      do { if ('([{'.includes(css[i])) depth++; else if (')]}'.includes(css[i])) depth--; skip(); } while (i < n && depth);
      prelude += css.slice(from, i);
    } else if (c === ';' || c === '}') { i++; add(null); } else { const from = i; skip(); prelude += css.slice(from, i); }
  }
  add(null);
  void start;
  return out;
}
const strip = (s) => s.replace(/\/\*[^]*?(\*\/|$)/g, '').replace(/<!--|-->/g, '').trim().replace(/\s+/g, ' ');
/// Splits a block into runs of declarations and `[RULE, text]`.
const RULE = Symbol();
const BLOCK_RULES = /^(media|supports|container|layer|scope|starting-style|(top|bottom)-(left|center|right)(-corner)?|(left|right)-(top|middle|bottom)|apply|mixin|contents)$/;
function splitBlock(css, scoped = false) {
  const out = [];
  let run = '', i = 0, start = 0;
  const n = css.length;
  const rule = () => {
    const text = css.slice(start, i), s = strip(text);
    const at = /^@([-\w]*)/.exec(s)?.[1].toLowerCase();
    if (at === undefined && /^[-\w]+\s*:/.test(s)) {
      // The value of a property can be one block that is worked out later.
      if (/^[-\w]+\s*:\s*\{[^]*\bvar\(/.test(s)) return;
      // What is neither a declaration nor a rule does not divide those around it.
      if (N.selectorText(s.slice(0, s.indexOf('{')), 2, '') === null) { start = i; return; }
    }
    if (at !== undefined && !BLOCK_RULES.test(at) && !(scoped && /^(position-try|(-webkit-)?keyframes|page|font-face|property|counter-style|font-feature-values|font-palette-values|function|view-transition)$/.test(at))) { start = i; return; }
    if (strip(run)) out.push(run);
    run = ''; out.push([RULE, text]); start = i;
  };
  while (i < n) {
    const c = css[i];
    if (c === '"' || c === "'") { i++; while (i < n && css[i] !== c) i += css[i] === '\\' ? 2 : 1; i++; }
    else if (c === '\\') i += 2;
    else if (c === '(' || c === '[') { let d = 0; do { if ('([{'.includes(css[i])) d++; else if (')]}'.includes(css[i])) d--; i++; } while (i < n && d); }
    else if (c === '/' && css[i + 1] === '*') { const e = css.indexOf('*/', i + 2); i = e < 0 ? n : e + 2; }
    else if (c === ';') { i++; if (strip(css.slice(start, i))[0] === '@') rule(); else { run += css.slice(start, i); start = i; } }
    else if (c === '{') {
      let d = 0;
      do {
        const c = css[i];
        if (c === '{') d++; else if (c === '}') d--;
        else if (c === '"' || c === "'") { i++; while (i < n && css[i] !== c) i += css[i] === '\\' ? 2 : 1; }
        i++;
      } while (i < n && d);
      // Custom properties can hold blocks.
      if (!/^\s*--[-\w]*\s*:/.test(css.slice(start, i))) rule();
    }
    else i++;
  }
  run += css.slice(start);
  if (strip(run)) out.push(run);
  return out;
}

/// Whether declarations may stand among the rules of `r`.
const isNested = (r) => { while (r) { if (r instanceof CSSStyleRule || r instanceof CSSScopeRule) return true; r = r.parentRule; } return false; };
/** The canonical text of a selector in a rule, or null if it is invalid. */
function selectorIn(text, sheet, parent) {
  return N.selectorText(text, !isNested(parent) ? 0 : isScoped(parent) ? 1 : 2, sheet ? namespacesOf(sheet) : '');
}
/** The `@namespace` rules of sheets, which decide what selectors mean. */
const namesIn = new WeakMap();
const namespacesOf = (sheet) => namesIn.get(sheet) ?? '';
const nameSpaces = (sheet, rules) => namesIn.set(sheet, rules.filter((r) => r instanceof CSSNamespaceRule).map((r) => r.cssText).join(''));
const isScoped = (r) => { while (r && !(r instanceof CSSStyleRule)) { if (r instanceof CSSScopeRule) return true; r = r.parentRule; } return false; };

/** Rules that are shown through a proxy. */
const shownAs = new WeakMap(), rawOf = new WeakMap();
/** The rules that styles are of. */
const ruleOf = new WeakMap();
const styleIn = (rule, text, kind) => { const s = N.newStyle(text, () => touch(rule), kind); ruleOf.set(s, rule); return s; };
/** Parts a rule from its sheet, with all that is in it. */
let detach;
const RULES = {};
class CSSRule {
  #sheet; #parent;
  constructor(key = 0, sheet, parent) { secret(key); this.#sheet = sheet; this.#parent = parent; }
  static {
    const alone = (r) => { r = rawOf.get(r) ?? r; r.#sheet = null; if (r instanceof CSSGroupingRule || r instanceof CSSKeyframesRule) for (const c of r.cssRules) alone(c); };
    detach = (r) => { alone(r); (rawOf.get(r) ?? r).#parent = null; };
  }
  get type() { this.#sheet; return 0; }
  get cssText() { this.#sheet; return ''; }
  set cssText(_) { this.#sheet; }
  get parentRule() { return shownAs.get(this.#parent) ?? this.#parent; }
  get parentStyleSheet() { return this.#sheet; }
}
constants(CSSRule, { STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, MARGIN_RULE: 9, NAMESPACE_RULE: 10, COUNTER_STYLE_RULE: 11, SUPPORTS_RULE: 12, FONT_FEATURE_VALUES_RULE: 14 });
expose('CSSRule', CSSRule);
/** The rule was changed, so the sheet that is in use has to be too. */
function touch(rule) {
  let r = shownAs.get(rule) ?? rule;
  while (r.parentRule) r = r.parentRule;
  if (r.parentStyleSheet) sheetChanged(r.parentStyleSheet, r);
}
const listOf = new WeakMap();
class CSSRuleList {
  constructor(key = 0, rules) { secret(key); listOf.set(this, rules); }
  get length() { return listOf.get(this)().length; }
  item(i) { return listOf.get(this)()[i >>> 0] ?? null; }
}
const ruleList = indexed(CSSRuleList, (l) => listOf.get(l)());
expose('CSSRuleList', CSSRuleList);

function insertInto(rules, text, index, sheet, parent, who = 'insertRule', of = 'CSSStyleSheet') {
  const what = `Failed to execute '${who}' on '${of}': `;
  text = `${text}`;
  if (index > rules.length) throw error('IndexSizeError', `${what}The index provided (${index}) is larger than the maximum index (${rules.length}).`);
  const plain = !isNested(parent) && !inFunction(parent);
  if (parent && plain && /^\s*@(import|namespace)\b/i.test(text)) throw error('HierarchyRequestError', `${what}Failed to insert the rule.`);
  const parsed = !plain || splitRules(text).length === 1 ? makeRules(text, sheet, parent) : [];
  if (parsed.length !== 1) throw error('SyntaxError', `${what}Failed to parse the rule '${text}'.`);
  let r = parsed[0];
  if (!parent) {
    // `@import` goes before `@namespace`, and both before the others.
    const rank = (x) => x instanceof CSSImportRule ? 0 : x instanceof CSSNamespaceRule ? 1 : x instanceof CSSLayerStatementRule ? -1 : 2, own = rank(r);
    if (own === 0 && sheetState(sheet).constructed) throw error('SyntaxError', `${what}Can't insert @import rules into a constructed stylesheet.`);
    // Behind the first ordinary rule there are only more of them.
    let early = false;
    if (own === 2) for (let i = index; i < rules.length; i++) { const k = rank(rules[i]); if (k === 2) break; if (k >= 0) { early = true; break; } }
    if (early || own >= 0 && own < 2 && (rules.slice(0, index).some((x) => rank(x) > own) || rules.slice(index).some((x) => rank(x) >= 0 && rank(x) < own))) {
      if (own === 1) nameSpaces(sheet, rules);
      throw error('HierarchyRequestError', `${what}Failed to insert the rule.`);
    }
    if (own === 1 && rules.some((x) => rank(x) === 2)) { nameSpaces(sheet, rules); throw error('InvalidStateError', `${what}Failed to insert the rule`); }
    if (own === 0) r = makeRules(text, sheet, parent, [N.addImport(sheetState(sheet).slot, rules.slice(0, index).filter((x) => rank(x) === 0).length, text)])[0];
  }
  rules.splice(index, 0, r);
  return r;
}
/** How many of the first rules of a sheet are imports, which only layers and namespaces stand between. */
const importsBefore = (rules, index) => {
  let n = 0;
  for (let i = 0; i < index; i++) {
    const x = rules[i];
    if (x instanceof CSSImportRule) n++;
    else if (!(x instanceof CSSNamespaceRule || x instanceof CSSLayerStatementRule)) break;
  }
  return n;
};
const checkIndex = (i, l, who = 'deleteRule', of = 'CSSStyleSheet') => { if (i >= l.length) throw error('IndexSizeError', `Failed to execute '${who}' on '${of}': The index provided (${i}) is larger than the maximum index (${l.length - 1}).`); };
const indent = (s) => `  ${s}`;
const shownRules = (r) => [...r.cssRules].filter((x) => !(x instanceof CSSNestedDeclarations) || x.style.length);
class CSSGroupingRule extends CSSRule {
  #rules; #list = null;
  constructor(key, sheet, parent, body) { super(key, sheet, parent); this.#rules = makeRules(body, sheet, this); }
  get cssRules() { return this.#list ??= ruleList(new CSSRuleList(SECRET, () => this.#rules)); }
  insertRule(rule, index = 0) { this.#rules; need(arguments, 1, 'insertRule', 'CSSGroupingRule'); insertInto(this.#rules, rule, index >>> 0, this.parentStyleSheet, this, 'insertRule', 'CSSGroupingRule'); touch(this); return index >>> 0; }
  deleteRule(index) { this.#rules; need(arguments, 1, 'deleteRule', 'CSSGroupingRule'); checkIndex(index >>> 0, this.#rules, 'deleteRule', 'CSSGroupingRule'); detach(this.#rules.splice(index >>> 0, 1)[0]); touch(this); }
}
const bodyText = (r) => { const l = shownRules(r); return l.length ? `{\n${l.map((x) => indent(x.cssText)).join('\n')}\n}` : '{\n}'; };
expose('CSSGroupingRule', CSSGroupingRule);
for (const C of [CSSRule, CSSRuleList, CSSGroupingRule]) Object.defineProperty(C, 'length', { value: 0, configurable: true });
class CSSStyleRule extends CSSGroupingRule {
  #selector; #style;
  constructor(key, sheet, parent, prelude, body) {
    const [first, ...others] = splitBlock(body), plain = typeof first === 'string';
    super(key, sheet, parent, plain ? others : first ? [first, ...others] : []);
    const decls = plain ? first : '';
    this.#selector = prelude; this.#style = styleIn(this, decls);
  }
  get type() { return 1; }
  get selectorText() { return this.#selector; }
  set selectorText(v) { v = selectorIn(`${v}`, this.parentStyleSheet, this.parentRule); if (v !== null) { this.#selector = v; touch(this); } }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get styleMap() { return declaredMap(this); }
  get cssText() {
    const d = this.#style.cssText, l = shownRules(this);
    if (!l.length) return `${this.#selector} { ${d}${d ? ' ' : ''}}`;
    return `${this.#selector} {${d ? `\n  ${d}` : ''}\n${l.map((x) => indent(x.cssText)).join('\n')}\n}`;
  }
}
expose('CSSStyleRule', CSSStyleRule);
class CSSNestedDeclarations extends CSSRule {
  #style;
  constructor(key, sheet, parent, text) { super(key, sheet, parent); this.#style = styleIn(this, text); }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return this.#style.cssText; }
}
expose('CSSNestedDeclarations', CSSNestedDeclarations);
class CSSConditionRule extends CSSGroupingRule {
  #condition;
  constructor(key, sheet, parent, prelude, body) { super(key, sheet, parent, body); this.#condition = prelude; }
  get conditionText() { return this.#condition; }
}
expose('CSSConditionRule', CSSConditionRule);
const mediaOf = new WeakMap();
class MediaList {
  constructor(key = 0, get, set) { secret(key); mediaOf.set(this, { get, set }); }
  #all() { return mediaList(this); }
  get length() { return this.#all().length; }
  get mediaText() { return this.#all().join(', '); }
  set mediaText(v) { mediaOf.get(this).set(v === null ? '' : `${v}`); }
  item(i) { const l = this.#all(); need(arguments, 1, 'item', 'MediaList'); return l[i >>> 0] ?? null; }
  appendMedium(m) { this.#all(); need(arguments, 1, 'appendMedium', 'MediaList'); if (commaIn(`${m}`)) return; m = N.mediaText(m); const l = this.#all(); if (!l.includes(m)) this.mediaText = [...l, m].join(', '); }
  deleteMedium(m) { this.#all(); need(arguments, 1, 'deleteMedium', 'MediaList'); m = N.mediaText(m); const l = this.#all(); if (!l.includes(m)) throw error('NotFoundError', `Failed to execute 'deleteMedium' on 'MediaList': Failed to delete '${m}'.`); this.mediaText = l.filter((x) => x !== m).join(', '); }
  toString() { return this.#all().join(', '); }
}
/** Whether a list has more than one part. */
const commaIn = (t) => { let d = 0; for (const c of t) { if (c === '(') d++; else if (c === ')') d--; else if (c === ',' && d <= 0) return true; } return false; };
const mediaList = (l) => mediaOf.get(l).get().split(',').map((x) => N.mediaText(x)).filter(Boolean);
const makeMedia = indexed(MediaList, mediaList);
expose('MediaList', MediaList);
class CSSMediaRule extends CSSConditionRule {
  #text; #media = null;
  constructor(key, sheet, parent, prelude, body) { super(key, sheet, parent, prelude, body); this.#text = prelude; }
  get type() { return 4; }
  get media() { return this.#media ??= makeMedia(new MediaList(SECRET, () => this.#text, (t) => { this.#text = t; touch(this); })); }
  set media(v) { this.media.mediaText = v; }
  get conditionText() { return this.media.mediaText; }
  get matches() { return N.matchMedia(this.conditionText); }
  get cssText() { return `@media ${this.conditionText} ${bodyText(this)}`; }
}
expose('CSSMediaRule', CSSMediaRule);
class CSSSupportsRule extends CSSConditionRule {
  get type() { return 12; }
  get matches() { return N.supports(this.conditionText); }
  get cssText() { return `@supports ${this.conditionText} ${bodyText(this)}`; }
}
expose('CSSSupportsRule', CSSSupportsRule);
class CSSContainerRule extends CSSConditionRule {
  #list;
  constructor(key, sheet, parent, list, body) {
    const all = []; for (let i = 0; i < list.length; i += 2) all.push(Object.freeze({ name: list[i], query: list[i + 1] }));
    super(key, sheet, parent, all.map((c) => `${c.name} ${c.query}`.trim()).join(', '), body); this.#list = Object.freeze(all);
  }
  get conditions() { return this.#list; }
  get containerName() { return this.#list.length === 1 ? this.#list[0].name : ''; }
  get containerQuery() { return this.#list.length === 1 ? this.#list[0].query : ''; }
  get cssText() { return `@container ${this.conditionText} ${bodyText(this)}`; }
}
expose('CSSContainerRule', CSSContainerRule);
class CSSLayerBlockRule extends CSSGroupingRule {
  #name;
  constructor(key, sheet, parent, prelude, body) { super(key, sheet, parent, body); this.#name = prelude; }
  get name() { return this.#name; }
  get cssText() { return `@layer${this.#name ? ` ${this.#name}` : ''} ${bodyText(this)}`; }
}
expose('CSSLayerBlockRule', CSSLayerBlockRule);
class CSSLayerStatementRule extends CSSRule {
  #names;
  constructor(key, sheet, parent, prelude) { super(key, sheet, parent); this.#names = Object.freeze(prelude.split(',').map((x) => x.trim())); }
  get nameList() { return this.#names; }
  get cssText() { return `@layer ${this.#names.join(', ')};`; }
}
expose('CSSLayerStatementRule', CSSLayerStatementRule);
class CSSScopeRule extends CSSGroupingRule {
  #text;
  constructor(key, sheet, parent, prelude, body) { super(key, sheet, parent, body); this.#text = prelude; }
  #part(i) { const t = /^(?:\(([^]*?)\))?\s*(?:to\s*\(([^]*)\))?$/i.exec(this.#text)?.[i]; return t === undefined ? null : strip(t); }
  get start() { return this.#part(1); }
  get end() { return this.#part(2); }
  get cssText() { return `@scope${this.start === null ? '' : ` (${this.start})`}${this.end === null ? '' : ` to (${this.end})`} ${bodyText(this)}`; }
}
expose('CSSScopeRule', CSSScopeRule);
class CSSStartingStyleRule extends CSSGroupingRule {
  get cssText() { return `@starting-style ${bodyText(this)}`; }
}
expose('CSSStartingStyleRule', CSSStartingStyleRule);
class CSSImportRule extends CSSRule {
  #href; #media; #layer; #supports; #child;
  constructor(key, sheet, parent, [href, layer, supports, media], child) {
    super(key, sheet, parent);
    this.#href = href; this.#layer = layer; this.#supports = supports; this.#child = child;
    this.#media = makeMedia(new MediaList(SECRET, () => media, (t) => { media = t; }));
  }
  get type() { this.#href; return 3; }
  get href() { return this.#href; }
  get layerName() { return this.#layer; }
  get supportsText() { return this.#supports; }
  get media() { return this.styleSheet?.media ?? this.#media; } set media(v) { this.media.mediaText = v; }
  static childOf(r) { return r.#child; }
  get styleSheet() { return this.#child === undefined || !this.parentStyleSheet ? null : sheetFor(this.#child, this); }
  get cssText() { const m = this.media.mediaText; return `@import url(${N.quoted(this.#href)})${this.#layer === null ? '' : this.#layer ? ` layer(${this.#layer})` : ' layer'}${this.#supports === null ? '' : ` supports(${this.#supports})`}${m ? ` ${m}` : ''};`; }
}
const { childOf } = CSSImportRule;
delete CSSImportRule.childOf;
expose('CSSImportRule', CSSImportRule);
const block = (d) => `{ ${d}${d ? ' ' : ''}}`;
class CSSFontFaceRule extends CSSRule {
  #style;
  constructor(key, sheet, parent, body) {
    super(key, sheet, parent);
    this.#style = styleIn(this, body, 3);
  }
  get type() { this.#style; return 5; }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return `@font-face ${block(this.#style.cssText)}`; }
}
expose('CSSFontFaceRule', CSSFontFaceRule);
class CSSFontPaletteValuesRule extends CSSRule {
  #name; #style;
  constructor(key, sheet, parent, name, body) { super(key, sheet, parent); this.#name = name; this.#style = N.newStyle(body, () => {}, 4); }
  get name() { return this.#name; }
  get fontFamily() { return this.#style.getPropertyValue('font-family'); }
  get basePalette() { return this.#style.getPropertyValue('base-palette'); }
  get overrideColors() { return this.#style.getPropertyValue('override-colors'); }
  get cssText() { return `@font-palette-values ${N.escapeCss(this.#name)} ${block(this.#style.cssText)}`; }
}
expose('CSSFontPaletteValuesRule', CSSFontPaletteValuesRule);
let featureMap;
class CSSFontFeatureValuesMap {
  #values = new Map(); #most; #changed;
  static { featureMap = (most, changed) => { const m = new CSSFontFeatureValuesMap(SECRET); m.#most = most; m.#changed = changed; return m; }; }
  constructor(key) { if (key !== SECRET) throw new TypeError('Illegal constructor'); }
  get size() { return this.#values.size; }
  get(name) { need(arguments, 1, 'get', 'CSSFontFeatureValuesMap'); return this.#values.get(`${name}`)?.slice(); }
  has(name) { need(arguments, 1, 'has', 'CSSFontFeatureValuesMap'); return this.#values.has(`${name}`); }
  set(name, values) {
    need(arguments, 2, 'set', 'CSSFontFeatureValuesMap');
    const l = values !== null && typeof values === 'object' ? sequence(values).map((v) => v >>> 0) : [values >>> 0];
    if (!l.length || l.length > this.#most) throw error('InvalidAccessError', `Failed to execute 'set' on 'CSSFontFeatureValuesMap': ${l.length} values were provided.`);
    this.#values.set(`${name}`, l); this.#changed();
    return this;
  }
  delete(name) { need(arguments, 1, 'delete', 'CSSFontFeatureValuesMap'); const r = this.#values.delete(`${name}`); if (r) this.#changed(); return r; }
  clear() { if (this.#values.size) { this.#values.clear(); this.#changed(); } }
  forEach(f, self) { for (const [k, v] of this.#values) Reflect.apply(f, self, [v.slice(), k, this]); }
  keys() { return this.#values.keys(); } values() { return this.#values.values(); } entries() { return this.#values.entries(); }
}
hide(CSSFontFeatureValuesMap.prototype, Symbol.iterator, CSSFontFeatureValuesMap.prototype.entries);
expose('CSSFontFeatureValuesMap', CSSFontFeatureValuesMap);
const FEATURE_KINDS = [['swash', 1], ['stylistic', 1], ['ornaments', 1], ['annotation', 1], ['character-variant', 2], ['styleset', Infinity], ['historical-forms', 1]];
class CSSFontFeatureValuesRule extends CSSRule {
  #families; #display; #maps;
  constructor(key, sheet, parent, families, body) {
    super(key, sheet, parent);
    const [display, ...values] = N.featureValues(body);
    let ready = false;
    this.#families = families; this.#display = display;
    this.#maps = FEATURE_KINDS.map(([, most]) => featureMap(most, () => { if (ready) touch(this); }));
    for (let i = 0; i < values.length; i += 3) this.#maps[values[i]].set(values[i + 1], values[i + 2]);
    ready = true;
  }
  get type() { this.#maps; return 14; }
  get fontFamily() { return this.#families; }
  set fontFamily(v) { const f = N.featureFamilies(`${v}`); if (f !== null) { this.#families = f; touch(this); } }
  get annotation() { return this.#maps[3]; } get ornaments() { return this.#maps[2]; } get stylistic() { return this.#maps[1]; }
  get swash() { return this.#maps[0]; } get characterVariant() { return this.#maps[4]; } get styleset() { return this.#maps[5]; }
  get historicalForms() { return this.#maps[6]; }
  get cssText() {
    const parts = this.#display ? [`font-display: ${this.#display};`] : [];
    this.#maps.forEach((m, i) => { if (m.size) parts.push(`@${FEATURE_KINDS[i][0]} ${block([...m].map(([k, v]) => `${N.featureName(k)}: ${v.join(' ')};`).join(' '))}`); });
    return `@font-feature-values ${this.#families} ${block(parts.join(' '))}`;
  }
}
expose('CSSFontFeatureValuesRule', CSSFontFeatureValuesRule);
extend(CSSStyleDeclaration.prototype, { get cssFloat() { return this.getPropertyValue('float'); }, set cssFloat(v) { this.setProperty('float', v); } });
{
  const above = Object.getOwnPropertyDescriptor(CSSStyleDeclaration.prototype, 'parentRule').get;
  extend(CSSStyleDeclaration.prototype, { get parentRule() { void this.length; return ruleOf.get(this) ?? Reflect.apply(above, this, []); } });
}
class CSSPositionTryDescriptors extends CSSStyleDeclaration { constructor(key) { if (key !== SECRET) throw new TypeError('Illegal constructor'); } }
{
  const ends = (p) => ['', '-block', '-block-start', '-block-end', '-inline', '-inline-start', '-inline-end'].map((e) => p + e);
  const sizes = ['width', 'height', 'block-size', 'inline-size'];
  const all = [...ends('margin'), 'margin-top', 'margin-right', 'margin-bottom', 'margin-left', ...ends('inset'), 'top', 'left', 'right', 'bottom',
    ...sizes, ...sizes.map((s) => `min-${s}`), ...sizes.map((s) => `max-${s}`), 'place-self', 'align-self', 'justify-self', 'position-anchor', 'position-area'];
  for (const name of all) {
    for (const k of new Set([name, name.replace(/-(.)/g, (_, c) => c.toUpperCase())])) {
      extend(CSSPositionTryDescriptors.prototype, { get [k]() { return this.getPropertyValue(name); }, set [k](v) { this.setProperty(name, v); } });
    }
  }
}
expose('CSSPositionTryDescriptors', CSSPositionTryDescriptors);
const MARGIN_BOXES = /^(top-left-corner|top-left|top-center|top-right|top-right-corner|bottom-left-corner|bottom-left|bottom-center|bottom-right|bottom-right-corner|left-top|left-middle|left-bottom|right-top|right-middle|right-bottom)$/i;
class CSSPageRule extends CSSGroupingRule {
  #selector; #style;
  constructor(key, sheet, parent, selector, body) {
    const parts = splitBlock(body);
    super(key, sheet, parent, parts.filter((p) => typeof p !== 'string'));
    this.#selector = selector;
    this.#style = styleIn(this, parts.filter((p) => typeof p === 'string').join(';'), 1);
  }
  get type() { this.#style; return 6; }
  get selectorText() { return this.#selector; }
  set selectorText(v) { v = N.pageSelector(`${v}`); if (v !== null) { this.#selector = v; touch(this); } }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return `@page ${this.#selector}${this.#selector ? ' ' : ''}${block([this.#style.cssText, ...[...this.cssRules].map((r) => r.cssText)].filter(Boolean).join(' '))}`; }
}
expose('CSSPageRule', CSSPageRule);
class CSSPositionTryRule extends CSSRule {
  #name; #style;
  constructor(key, sheet, parent, name, body) {
    super(key, sheet, parent); this.#name = name;
    const own = splitBlock(body).filter((p) => typeof p === 'string').join(';');
    this.#style = Object.setPrototypeOf(styleIn(this, own, 2), CSSPositionTryDescriptors.prototype);
  }
  get name() { return N.escapeCss(this.#name); }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return `@position-try ${this.name} ${block(this.#style.cssText)}`; }
}
expose('CSSPositionTryRule', CSSPositionTryRule);
class CSSFunctionDescriptors extends CSSStyleDeclaration {
  constructor(key) { if (key !== SECRET) throw new TypeError('Illegal constructor'); }
  get result() { return this.getPropertyValue('result'); } set result(v) { this.setProperty('result', v); }
}
expose('CSSFunctionDescriptors', CSSFunctionDescriptors);
class CSSFunctionDeclarations extends CSSRule {
  #style;
  constructor(key, sheet, parent, text) { super(key, sheet, parent); this.#style = Object.setPrototypeOf(styleIn(this, text, 5), CSSFunctionDescriptors.prototype); }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return this.#style.cssText; }
}
expose('CSSFunctionDeclarations', CSSFunctionDeclarations);
const typeText = (t) => /[|*]|^$/.test(t) ? `type(${t})` : t;
class CSSFunctionRule extends CSSGroupingRule {
  #name; #type; #params;
  constructor(key, sheet, parent, [name, type, ...rest], body) {
    super(key, sheet, parent, body); this.#name = name; this.#type = type; this.#params = [];
    for (let i = 0; i < rest.length; i += 3) this.#params.push(rest.slice(i, i + 3));
  }
  get type() { this.#name; return 0; }
  get name() { return this.#name; }
  get returnType() { return this.#type; }
  getParameters() { return this.#params.map(([name, type, value]) => value === undefined ? { name, type } : { defaultValue: value, name, type }); }
  get cssText() {
    const list = this.#params.map(([n, t, v]) => `${N.cssEscape(n)}${t === '*' ? '' : ` ${typeText(t)}`}${v === undefined ? '' : `: ${v.includes(',') ? `{${v}}` : v}`}`);
    const body = [...this.cssRules].map((r) => r.cssText).filter(Boolean).join(' ');
    return `@function ${N.cssEscape(this.#name)}(${list.join(', ')})${this.#type === '*' ? '' : ` returns ${typeText(this.#type)}`} ${block(body)}`;
  }
}
expose('CSSFunctionRule', CSSFunctionRule);
const inFunction = (r) => { while (r) { if (r instanceof CSSFunctionRule) return true; r = r.parentRule; } return false; };
class CSSMarginRule extends CSSRule {
  #name; #style;
  constructor(key, sheet, parent, name, body) { super(key, sheet, parent); this.#name = name; this.#style = styleIn(this, body); }
  get type() { this.#style; return 9; }
  get name() { return this.#name; }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return `@${this.#name} ${block(this.#style.cssText)}`; }
}
expose('CSSMarginRule', CSSMarginRule);
class CSSKeyframeRule extends CSSRule {
  #key; #style;
  constructor(key, sheet, parent, prelude, body) { super(key, sheet, parent); this.#key = prelude; this.#style = styleIn(this, body, 6); }
  get type() { return 8; }
  get keyText() { return this.#key; }
  set keyText(v) { const k = N.keyframeSelector(`${v}`); if (k === null) throw error('SyntaxError', `Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '${v}' is invalid and cannot be parsed`); this.#key = k; touch(this); }
  get style() { return this.#style; } set style(v) { this.#style.cssText = v; }
  get cssText() { return `${this.#key} ${block(this.#style.cssText)}`; }
}
expose('CSSKeyframeRule', CSSKeyframeRule);
class CSSKeyframesRule extends CSSRule {
  #name; #rules; #list = null;
  constructor(key, sheet, parent, prelude, body) {
    super(key, sheet, parent);
    this.#name = prelude;
    this.#rules = splitRules(body).map((r) => this.#frame(r)).filter(Boolean);
  }
  get type() { return 7; }
  get name() { return this.#name; } set name(v) { this.#name = `${v}`; touch(this); }
  get cssRules() { return this.#list ??= ruleList(new CSSRuleList(SECRET, () => this.#rules)); }
  get length() { return this.#rules.length; }
  #frame([select, body]) { const k = body === null ? null : N.keyframeSelector(select); return k === null ? null : new CSSKeyframeRule(SECRET, this.parentStyleSheet, this, k, body); }
  static rulesOf(r) { return r.#rules; }
  appendRule(rule) { this.#rules; need(arguments, 1, 'appendRule', 'CSSKeyframesRule'); const l = splitRules(`${rule}`), r = l.length === 1 ? this.#frame(l[0]) : null; if (r) { this.#rules.push(r); touch(this); } }
  #find(select) { const k = N.keyframeSelector(`${select}`); return this.#rules.findLastIndex((r) => r.keyText === k); }
  deleteRule(select) { this.#rules; need(arguments, 1, 'deleteRule', 'CSSKeyframesRule'); const i = this.#find(select); if (i >= 0) { detach(this.#rules.splice(i, 1)[0]); touch(this); } }
  findRule(select) { this.#rules; need(arguments, 1, 'findRule', 'CSSKeyframesRule'); return this.#rules[this.#find(select)] ?? null; }
  get cssText() { return `@keyframes ${N.nameText(this.#name)} ${bodyText(this)}`; }
}
const makeFrames = indexed(CSSKeyframesRule, CSSKeyframesRule.rulesOf);
delete CSSKeyframesRule.rulesOf;
expose('CSSKeyframesRule', CSSKeyframesRule);
class CSSNamespaceRule extends CSSRule {
  #prefix; #uri;
  constructor(key, sheet, parent, [prefix, uri]) { super(key, sheet, parent); this.#prefix = prefix; this.#uri = uri; }
  get type() { return 10; }
  get namespaceURI() { return this.#uri; }
  get prefix() { return this.#prefix; }
  get cssText() { return `@namespace ${this.#prefix ? `${N.escapeCss(this.#prefix)} ` : ''}url(${N.quoted(this.#uri)});`; }
}
expose('CSSNamespaceRule', CSSNamespaceRule);
const quoted = (s) => `"${s.replace(/["\\]/g, '\\$&').replace(/\n/g, '\\a ')}"`;
class CSSPropertyRule extends CSSRule {
  #d;
  constructor(key, sheet, parent, d) { super(key, sheet, parent); this.#d = d; }
  get type() { this.#d; return 0; }
  get name() { return this.#d[0]; }
  get syntax() { return this.#d[1]; }
  get inherits() { return this.#d[2]; }
  get initialValue() { return this.#d[3]; }
  get cssText() {
    const [name, syntax, inherits, initial] = this.#d;
    return `@property ${N.cssEscape(name)} { syntax: ${quoted(syntax)}; inherits: ${inherits};${initial === null ? '' : ` initial-value: ${initial};`} }`;
  }
}
expose('CSSPropertyRule', CSSPropertyRule);
const COUNTER_PARTS = { system: 'system', symbols: 'symbols', additiveSymbols: 'additive-symbols', negative: 'negative', prefix: 'prefix', suffix: 'suffix', range: 'range', pad: 'pad', speakAs: 'speak-as', fallback: 'fallback' };
class CSSCounterStyleRule extends CSSRule {
  #name; #d = new Map();
  constructor(key, sheet, parent, name, body) {
    super(key, sheet, parent); this.#name = name;
    for (const run of splitBlock(body)) {
      if (typeof run !== 'string') continue;
      for (const p of splitRules(run)) {
        const i = p[0].indexOf(':'); if (i < 1) continue;
        const k = p[0].slice(0, i).trim().toLowerCase(), v = N.counterDescriptor(k, p[0].slice(i + 1));
        if (v !== null) this.#d.set(k, v);
      }
    }
  }
  get type() { return 11; }
  get name() { return N.escapeCss(this.#name); }
  set name(v) { v = N.counterName(`${v}`); if (v !== null) { this.#name = v; touch(this); } }
  get cssText() { return `@counter-style ${this.name} { ${[...this.#d].map(([k, v]) => `${k}: ${v}; `).join('')}}`; }
  static part(r, k) { return r.#d.get(k) ?? ''; }
  static set(r, k, v) {
    r.#d; v = `${v}`;
    v = N.counterDescriptor(k, v);
    if (v === null) return;
    const old = r.#d.get('system') ?? 'symbolic', kind = old.split(' ')[0];
    const count = k === 'symbols' ? N.cssItems(v) : 0;
    // The kind of system cannot change, and must keep what it needs.
    if (k === 'system' && v.split(' ')[0] !== kind) return;
    if (k === 'symbols' && (kind === 'extends' || (kind === 'numeric' || kind === 'alphabetic') && count < 2)) return;
    if (k === 'additive-symbols' && kind === 'extends') return;
    r.#d.set(k, v); touch(r);
  }
}
{
  const { part, set } = CSSCounterStyleRule;
  delete CSSCounterStyleRule.part; delete CSSCounterStyleRule.set;
  for (const [name, k] of Object.entries(COUNTER_PARTS)) {
    Object.defineProperty(CSSCounterStyleRule.prototype, name, {
      get: { get [name]() { return part(this, k); } }.__lookupGetter__(name),
      set: { set [name](v) { set(this, k, v); } }.__lookupSetter__(name),
      enumerable: true, configurable: true,
    });
  }
}
expose('CSSCounterStyleRule', CSSCounterStyleRule);
/** Any other rule, kept as it was written. */
class OtherRule extends CSSRule {
  #text;
  constructor(key, sheet, parent, text) { super(key, sheet, parent); this.#text = text; }
  get cssText() { return this.#text; }
}

function makeRules(css, sheet, parent, imports = []) {
  const out = [];
  let late = false;
  const nested = isNested(parent), called = inFunction(parent);
  let list = css;
  if (nested || called || Array.isArray(css)) {
    list = [];
    for (const s of Array.isArray(css) ? css : splitBlock(css, isScoped(parent))) {
      if (Array.isArray(s)) list.push(...splitRules(s[1])); else list.push([null, s]);
    }
  } else list = splitRules(css);
  for (const [prelude, body] of list) {
    const args = [SECRET, sheet, parent];
    if (called && (prelude === null ? !(body.trim()) : !/^@(media|supports|container)\b/i.test(prelude))) continue;
    if (prelude === null && called) {
      const r = new CSSFunctionDeclarations(...args, body);
      if (r.style.length) out.push(r);
      continue;
    }
    if (prelude === null) {
      const r = new CSSNestedDeclarations(...args, body);
      if (r.style.length) out.push(r);
      continue;
    }
    if (prelude[0] !== '@') {
      // This would be a property where those can be.
      if (!nested && /^--[-\w]*\s*:/.test(prelude)) continue;
      if (parent instanceof CSSPageRule) continue;
      const selector = body === null ? null : selectorIn(prelude, sheet, parent);
      if (selector !== null) { late = true; out.push(new CSSStyleRule(...args, selector, body)); }
      continue;
    }
    const [, name, raw] = /^@([-\w]+)\s*([^]*)$/.exec(prelude) ?? [, '', ''];
    const rest = raw.trim();
    if (!/^(import|namespace|charset)$/i.test(name) && !(body === null && /^layer$/i.test(name))) late = true;
    if (parent instanceof CSSPageRule) { if (body !== null && !rest && MARGIN_BOXES.test(name)) out.push(new CSSMarginRule(...args, name.toLowerCase(), body)); continue; }
    if (nested && !isScoped(parent) && !/^(media|supports|container|layer|scope|starting-style)$/i.test(name)) continue;
    switch (name.toLowerCase().replace(/^-(webkit|moz|o)-(?=keyframes)/, '')) {
      case 'charset': break;
      case 'import': if (body === null && !parent && !late && !out.some((r) => r instanceof CSSNamespaceRule)) { const parts = N.importRule(rest); if (parts) out.push(new CSSImportRule(...args, parts, imports.shift())); } break;
      case 'namespace': {
        const known = body === null && !parent && !late ? N.namespaceRule(rest) : null;
        if (!known) break;
        const rule = new CSSNamespaceRule(...args, known);
        namesIn.set(sheet, `${namespacesOf(sheet)}${rule.cssText}`);
        out.push(rule); break;
      }
      case 'layer': out.push(body === null ? new CSSLayerStatementRule(...args, rest) : new CSSLayerBlockRule(...args, rest, body)); break;
      case 'media': if (body !== null) out.push(new CSSMediaRule(...args, rest, body)); break;
      case 'supports': if (body !== null) out.push(new CSSSupportsRule(...args, rest, body)); break;
      case 'container': {
        const list = body === null ? null : N.containerConditions(rest);
        if (list) out.push(new CSSContainerRule(...args, list, body));
        break;
      }
      case 'scope': if (body !== null && N.validScope(rest)) out.push(new CSSScopeRule(...args, rest, body)); break;
      case 'starting-style': if (body !== null && !rest) out.push(new CSSStartingStyleRule(...args, body)); break;
      case 'font-face': if (body !== null) out.push(new CSSFontFaceRule(...args, body)); break;
      case 'font-palette-values': { const n = body === null ? null : N.paletteName(rest); if (n !== null) out.push(new CSSFontPaletteValuesRule(...args, n, body)); break; }
      case 'font-feature-values': { const f = body === null ? null : N.featureFamilies(rest); if (f !== null) out.push(new CSSFontFeatureValuesRule(...args, f, body)); break; }
      case 'page': { const p = body === null ? null : N.pageSelector(rest); if (p !== null) out.push(new CSSPageRule(...args, p, body)); break; }
      case 'position-try': { const n = body === null ? null : N.tryName(rest); if (n !== null) out.push(new CSSPositionTryRule(...args, n, body)); break; }
      case 'function': { const f = body === null ? null : N.functionRule(rest); if (f) out.push(new CSSFunctionRule(...args, f, body)); break; }
      case 'keyframes': { const n = body === null ? null : N.keyframesName(rest); if (n !== null) { const r = new CSSKeyframesRule(...args, n, body), p = makeFrames(r); shownAs.set(r, p); rawOf.set(p, r); out.push(p); } break; }
      case 'counter-style': { const n = N.counterName(rest); if (body !== null && n !== null) out.push(new CSSCounterStyleRule(...args, n, body)); break; }
      case 'property': { const p = body === null ? null : N.propertyRule(rest, body); if (p) out.push(new CSSPropertyRule(...args, p)); break; }
      case 'view-transition': if (body !== null && !rest) out.push(new (lazily(9).CSSViewTransitionRule)(...args, body)); break;
    }
  }
  return out;
}

for (const C of [CSSStyleRule, CSSImportRule, CSSNamespaceRule, CSSPageRule, CSSPositionTryRule, CSSPositionTryDescriptors, CSSFunctionRule, CSSFunctionDescriptors, CSSFunctionDeclarations, CSSMarginRule, CSSKeyframeRule, CSSKeyframesRule, CSSFontFaceRule, CSSFontPaletteValuesRule, CSSFontFeatureValuesRule, CSSFontFeatureValuesMap, CSSConditionRule, CSSMediaRule, CSSSupportsRule, CSSContainerRule, CSSLayerBlockRule, CSSLayerStatementRule, CSSScopeRule, CSSStartingStyleRule, CSSPropertyRule, CSSCounterStyleRule, CSSNestedDeclarations, MediaList])
  Object.defineProperty(C, 'length', { value: 0, configurable: true });

class StyleSheet {
  constructor(key = 0) { secret(key); }
  get type() { sheetState(this); return 'text/css'; }
  get href() { return sheetInfo(this)[1]; }
  get ownerNode() { return sheetInfo(this)[3]; }
  get parentStyleSheet() { return sheetState(this).rule?.parentStyleSheet ?? null; }
  get title() { const i = sheetInfo(this); return i[3]?.getAttribute('title') || i[7]; }
  get media() {
    const s = sheetState(this);
    return s.media ??= makeMedia(new MediaList(SECRET, () => sheetInfo(this)[2], (t) => N.setSheetMedia(s.slot, t)));
  }
  set media(v) { this.media.mediaText = v; }
  get disabled() { return sheetInfo(this)[4]; }
  set disabled(v) { N.setSheetDisabled(sheetState(this).slot, !!v); }
}
expose('StyleSheet', StyleSheet);
let sheetState, sheetInfo, sheetFor, sheetChanged;
const sheets = new Map();
class CSSStyleSheet extends StyleSheet {
  #s;
  static {
    sheetState = (s) => s.#s;
    sheetInfo = (s) => N.sheetInfo(s.#s.slot);
    sheetFor = (slot, rule = null) => {
      let s = sheets.get(slot);
      if (!s) { s = new CSSStyleSheet(SECRET, slot); s.#s.rule = rule; sheets.set(slot, s); }
      return s;
    };
    sheetChanged = (s, rule) => {
      const i = s.#s.rules?.filter((r) => !(r instanceof CSSImportRule)).indexOf(rule) ?? -1;
      if (i < 0) return;
      s.#split();
      N.spliceSheet(s.#s.slot, i, 1, [rule.cssText]);
    };
  }
  constructor(options = {}, slot = undefined) {
    super(SECRET);
    if (options !== SECRET && options !== null && typeof options !== 'object' && typeof options !== 'function') throw new TypeError("Failed to construct 'CSSStyleSheet': The provided value is not of type 'CSSStyleSheetInit'.");
    if (options === SECRET) { this.#s = { slot, rules: null, split: false, constructed: false, rule: null, media: null, list: null }; return; }
    const media = options?.media ?? '';
    this.#s = { slot: N.newSheet(typeof media === 'string' ? media : media.mediaText), rules: [], split: true, constructed: true, rule: null, media: null, list: null };
    if (options?.disabled) this.disabled = true;
    sheets.set(this.#s.slot, this);
  }
  #rules() {
    if (this.#s.rules) return this.#s.rules;
    const info = N.sheetInfo(this.#s.slot, true);
    if (!this.#s.constructed && !info[6]) throw error('SecurityError', "Failed to read the 'cssRules' property from 'CSSStyleSheet': Cannot access rules");
    return this.#s.rules ??= makeRules(info[0], this, null, [...info[5]]);
  }
  /** Makes each rule a part of its own, so that they can be changed. */
  #split() {
    if (this.#s.split) return;
    this.#s.split = true;
    N.spliceSheet(this.#s.slot, 0, 1, this.#rules().filter((r) => !(r instanceof CSSImportRule)).map((r) => r.cssText));
  }
  get ownerRule() { return this.#s.rule; }
  get cssRules() { this.#rules(); return this.#s.list ??= ruleList(new CSSRuleList(SECRET, () => this.#rules())); }
  get rules() { this.#s; return this.cssRules; }
  insertRule(rule, index = 0) {
    this.#s; need(arguments, 1, 'insertRule', 'CSSStyleSheet');
    return this.#insert(rule, index >>> 0, 'insertRule');
  }
  #insert(rule, index, who) {
    const rules = this.#rules();
    this.#split();
    const r = insertInto(rules, rule, index, this, null, who);
    const at = index - importsBefore(rules, index);
    if (!(r instanceof CSSImportRule)) N.spliceSheet(this.#s.slot, at, 0, [`${rule}`]);
    return index;
  }
  deleteRule(index) { this.#s; need(arguments, 1, 'deleteRule', 'CSSStyleSheet'); this.#delete(index >>> 0, 'deleteRule'); }
  #delete(index, who) {
    const rules = this.#rules();
    checkIndex(index, rules, who);
    if (rules[index] instanceof CSSNamespaceRule) {
      if (rules.some((r) => !(r instanceof CSSImportRule || r instanceof CSSNamespaceRule))) throw error('InvalidStateError', `Failed to execute '${who}' on 'CSSStyleSheet': Failed to delete rule`);
      nameSpaces(this, rules.filter((_, i) => i !== index));
    }
    this.#split();
    const at = index - importsBefore(rules, index);
    const [r] = rules.splice(index, 1);
    if (r instanceof CSSImportRule) { const c = childOf(r); if (c !== undefined) N.dropImport(this.#s.slot, c); } else N.spliceSheet(this.#s.slot, at, 1, []);
    detach(r);
  }
  addRule(selector = 'undefined', style = 'undefined', index = undefined) { this.#insert(`${selector} { ${style} }`, index === undefined ? this.#rules().length : index >>> 0, 'addRule'); return -1; }
  removeRule(index = 0) { this.#delete(index >>> 0, 'removeRule'); }
  replaceSync(text) {
    this.#s; need(arguments, 1, 'replaceSync', 'CSSStyleSheet');
    if (!this.#s.constructed) throw error('NotAllowedError', "Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.");
    N.setSheetText(this.#s.slot, `${text}`.replace(/@import[^;]*;/gi, ''));
    this.#s.rules?.forEach(detach);
    this.#s.rules = null; this.#s.split = false;
  }
  async replace(text) {
    this.#s; need(arguments, 1, 'replace', 'CSSStyleSheet');
    if (!this.#s.constructed) throw error('NotAllowedError', "Failed to execute 'replace' on 'CSSStyleSheet': Can't call replace on non-constructed CSSStyleSheets.");
    this.replaceSync(text);
    return this;
  }
}
expose('CSSStyleSheet', CSSStyleSheet);
class StyleSheetList {
  constructor(key = 0, root) { secret(key); N.sheetsOf(root); listOf.set(this, () => N.sheetsOf(root).map((s) => sheetFor(s))); }
  get length() { return listOf.get(this)().length; }
  item(i) { return listOf.get(this)()[i >>> 0] ?? null; }
}
const sheetList = indexed(StyleSheetList, (l) => listOf.get(l)());
expose('StyleSheetList', StyleSheetList);

const sheetLists = new WeakMap(), adopted = new WeakMap();
const styleRoot = {
  get styleSheets() {
    let l = sheetLists.get(this);
    if (!l) sheetLists.set(this, l = sheetList(new StyleSheetList(SECRET, this)));
    return l;
  },
  get adoptedStyleSheets() {
    let l = adopted.get(this);
    if (!l) {
      const root = this;
      let queued = false;
      const list = [];
      const use = () => { if (queued) return; queued = true; queueMicrotask(() => { queued = false; }); };
      const apply = () => { use(); N.adopt(root, [...(root === document ? fontSheets() : []), ...list.map((s) => sheetState(s).slot)]); queued = false; };
      N.sheetsOf(root);
      const check = (v) => {
        if (!(v instanceof CSSStyleSheet)) throw isA(v, 'CSSStyleSheet') ? error('NotAllowedError', 'Sharing constructed stylesheets in multiple documents is not allowed') : new TypeError("Failed to convert value to 'CSSStyleSheet'.");
        if (!sheetState(v).constructed) throw error('NotAllowedError', "Can't adopt non-constructed stylesheets.");
      };
      const put = (t, k, v) => {
        const i = typeof k === 'string' ? Number(k) : NaN;
        if (String(i >>> 0) !== k) {
          const same = t[k] === v, ok = Reflect.defineProperty(t, k, k === 'length' ? { value: v } : { value: v, writable: true, enumerable: true, configurable: true });
          if (k === 'length' && !same) apply();
          return ok;
        }
        check(v);
        if (i > t.length) return false;
        const same = t[i] === v;
        Reflect.defineProperty(t, k, { value: v, writable: true, enumerable: true, configurable: true });
        if (!same) apply();
        return true;
      };
      l = new Proxy(list, {
        set: put,
        defineProperty(t, k, d) {
          if ('get' in d || 'set' in d) return false;
          if (k === 'length') return !d.configurable && !d.enumerable && (!('value' in d) || put(t, k, d.value));
          return d.configurable !== false && d.enumerable !== false && d.writable !== false && 'value' in d && put(t, k, d.value);
        },
        deleteProperty(t, k) {
          const i = typeof k === 'string' ? Number(k) : NaN;
          if (String(i >>> 0) !== k) return Reflect.deleteProperty(t, k);
          if (i >= t.length) return true;
          if (i !== t.length - 1) return false;
          t.length = i; apply();
          return true;
        },
        preventExtensions() { return false; },
      });
      adopted.set(this, l);
      applyAdopted.set(this, apply);
    }
    // Sheets don't follow their shadow tree into the document of another page.
    if (l.length && this !== document && this.ownerDocument !== document && this.ownerDocument?.defaultView) l.length = 0;
    return l;
  },
  set adoptedStyleSheets(v) {
    const what = `Failed to set the 'adoptedStyleSheets' property on '${this instanceof ShadowRoot ? 'ShadowRoot' : 'Document'}': `;
    if (v === null || typeof v !== 'object' && typeof v !== 'function') throw new TypeError(`${what}The provided value cannot be converted to a sequence.`);
    const all = sequence(v);
    for (const s of all) if (!isA(s, 'CSSStyleSheet')) throw new TypeError(`${what}Failed to convert value to 'CSSStyleSheet'.`);
    for (const s of all) {
      if (!(s instanceof CSSStyleSheet)) throw error('NotAllowedError', `${what}Sharing constructed stylesheets in multiple documents is not allowed`);
      if (!sheetState(s).constructed) throw error('NotAllowedError', `${what}Can't adopt non-constructed stylesheets.`);
    }
    const l = this.adoptedStyleSheets;
    if (l.length === all.length && all.every((s, i) => l[i] === s)) return;
    l.length = 0;
    l.push(...all);
    applyAdopted.get(this)();
  },
};
const applyAdopted = new WeakMap();
extend(Document.prototype, styleRoot);
extend(ShadowRoot.prototype, styleRoot);
for (const name of ['HTMLStyleElement', 'HTMLLinkElement', 'SVGStyleElement']) extend(global[name].prototype, {
  get sheet() { const s = N.sheetOf(this); return s === null ? null : sheetFor(s); },
});
extend(global.HTMLStyleElement.prototype, { get disabled() { return this.sheet?.disabled ?? false; }, set disabled(v) { if (this.sheet) this.sheet.disabled = v; } });

const units = {};
for (const u of ['number', 'percent', 'em', 'ex', 'ch', 'ic', 'rem', 'lh', 'rlh', 'cap', 'rex', 'rch', 'ric', 'rcap', 'vw', 'vh', 'vi', 'vb', 'vmin', 'vmax', 'svw', 'svh', 'svi', 'svb', 'svmin', 'svmax',
  'lvw', 'lvh', 'lvi', 'lvb', 'lvmin', 'lvmax', 'dvw', 'dvh', 'dvi', 'dvb', 'dvmin', 'dvmax', 'cqw', 'cqh', 'cqi', 'cqb', 'cqmin', 'cqmax', 'cm', 'mm', 'in', 'pt', 'pc', 'px', 'Q',
  'deg', 'grad', 'rad', 'turn', 's', 'ms', 'Hz', 'kHz', 'dpi', 'dpcm', 'dppx', 'x', 'fr'])
  units[u] = { [u](v) { need(arguments, 1, u, 'CSS'); return new CSSUnitValue(v, u); } }[u];
/** Escapes text that may have halves of characters, which stay as they are. */
const escapeAll = (s) => s.split(/([\ud800-\udfff])/u).map((p, i) => i % 2 ? p : i ? N.cssEscape(`x${p}`).slice(1) : p || s === '' ? N.cssEscape(p) : '').join('');
const CSS = extend({}, {
  supports(name, value) { need(arguments, 1, 'supports', 'CSS'); return arguments.length > 1 ? N.supports(name, value) : N.supports(name); },
  escape(s) { need(arguments, 1, 'escape', 'CSS'); return escapeAll(`${s}`); },
  registerProperty(definition) {
    need(arguments, 1, 'registerProperty', 'CSS');
    const failed = "Failed to execute 'registerProperty' on 'CSS': ";
    if (definition !== undefined && definition !== null && typeof definition !== 'object' && typeof definition !== 'function') throw new TypeError(`${failed}The provided value is not of type 'PropertyDefinition'.`);
    let { inherits, initialValue, name, syntax = '*' } = definition ?? {};
    for (const [k, v] of [['inherits', inherits], ['name', name]]) if (v === undefined) throw new TypeError(`${failed}Failed to read the '${k}' property from 'PropertyDefinition': Required member is undefined.`);
    name = `${name}`; syntax = `${syntax}`; if (initialValue !== undefined) initialValue = `${initialValue}`;
    if (!name.startsWith('--') || name.length < 3) throw new DOMException(`${failed}The name provided is not a custom property name.`, 'SyntaxError');
    const wrong = N.canRegister(syntax, initialValue);
    if (wrong !== null) throw new DOMException(failed + wrong, 'SyntaxError');
    if (registered.has(name)) throw new DOMException(`${failed}The name provided has already been registered.`, 'InvalidModificationError');
    registered.add(name);
    const s = new CSSStyleSheet();
    s.replaceSync(`@property ${N.cssEscape(name)} { syntax: ${quoted(syntax)}; inherits: ${!!inherits}; ${initialValue === undefined ? '' : `initial-value: ${initialValue};`} }`);
    extraSheets.push(sheetState(s).slot); applyFonts();
  },
  ...units,
});
Object.defineProperty(CSS, Symbol.toStringTag, { value: 'CSS', configurable: true });
hide(global, 'CSS', CSS);

// ---- fonts ---------------------------------------------------------------

const registered = new Set(), extraSheets = [], faces = new Set();
let faceSheet = null;
const fontSheets = () => faceSheet === null ? extraSheets : [faceSheet, ...extraSheets];
function applyFonts() { document.adoptedStyleSheets; applyAdopted.get(document)(); }
const FACE = { style: 'font-style', weight: 'font-weight', stretch: 'font-width', unicodeRange: 'unicode-range', featureSettings: 'font-feature-settings', variationSettings: 'font-variation-settings',
  display: 'font-display', ascentOverride: 'ascent-override', descentOverride: 'descent-override', lineGapOverride: 'line-gap-override', sizeAdjust: 'size-adjust' };
const FACE_DEFAULTS = { style: 'normal', weight: 'normal', stretch: 'normal', unicodeRange: 'U+0-10FFFF', featureSettings: 'normal', variationSettings: 'normal', display: 'auto', ascentOverride: 'normal', descentOverride: 'normal', lineGapOverride: 'normal', sizeAdjust: '100%' };
const faceValue = (k, v) => k === 'unicodeRange' && /^u\+0-10ffff$/i.test(v) ? FACE_DEFAULTS[k] : N.faceDescriptor(FACE[k], v);
const STATUS_OF = ['unloaded', 'loading', 'loaded', 'error'];
/** What is known of each FontFace. `id` marks those that a script made. */
const faceStates = new WeakMap(), faceById = new Map(), ruleFaces = new Map();
let faceId = 0, inUse = new Set(), pageFonts = null;
const newFace = (o, s) => {
  const loaded = Promise.withResolvers();
  loaded.promise.catch(() => {});
  faceStates.set(o, { status: 0, loaded, index: -1, ...s });
};
/** The promise for a face, which the page can be loading by itself. */
const loadedOf = (s) => { if (s.status < 2 && s.id === 0) watchFonts(pageFonts); return s.loaded.promise; };
class FontFace {
  constructor(family, source) {
    const d = arguments[2];
    if (family === SECRET) { newFace(this, { id: 0, d: source }); return; }
    need(arguments, 2, 'constructor', 'FontFace');
    const s = { id: ++faceId, d: { family: `${family}`, ...FACE_DEFAULTS } };
    let bad = null;
    for (const k in FACE) {
      const given = k === 'stretch' && d?.width !== undefined ? d.width : d?.[k];
      if (given === undefined) continue;
      const v = faceValue(k, `${given}`);
      if (v === null) bad ??= error('SyntaxError', `Failed to construct 'FontFace': Failed to set '${given}' as a property value.`); else s.d[k] = v;
    }
    const data = source instanceof ArrayBuffer || ArrayBuffer.isView(source);
    s.source = data ? `url(data:font/ttf;base64,${N.base64(viewBytes(source))})` : `${source}`;
    if (data && N.isFont(viewBytes(source))) s.file = [0, viewBytes(source).slice()];
    newFace(this, s);
    if (bad) { for (const k in s.d) s.d[k] = ''; setFace(this, 3, bad); return; }
    if (data) setFace(this, s.file ? 2 : 3, error('SyntaxError', "Failed to construct 'FontFace': The font data could not be read."));
    else if (!N.fontSources(s.source).length) setFace(this, 3, error('SyntaxError', `Failed to construct 'FontFace': The source provided ('${source}') could not be parsed as a value list.`));
  }
  get status() { return STATUS_OF[faceStates.get(this).status]; }
  get loaded() { const s = faceStates.get(this); return s ? loadedOf(s) : Promise.reject(new TypeError('Illegal invocation')); }
  get family() { return faceStates.get(this).d.family; }
  set family(v) { faceStates.get(this).d.family = `${v}`; if (faces.has(this)) applyFaces(); }
  get width() { return faceStates.get(this).d.stretch; } set width(v) { this.stretch = v; }
  load() {
    const s = faceStates.get(this);
    if (!s) return Promise.reject(new TypeError('Illegal invocation'));
    if (s.status !== 0) return loadedOf(s);
    readFaces();
    if (s.status !== 0) return loadedOf(s);
    setFace(this, 1);
    if (s.index >= 0) { N.loadFace(s.index); watchFonts(pageFonts); } else fetchFace(this, s);
    return s.loaded.promise;
  }
}
for (const k in FACE) {
  extend(FontFace.prototype, { get [k]() { return faceStates.get(this).d[k]; }, set [k](v) {
    if (!faceStates.has(this)) throw new TypeError('Illegal invocation');
    const t = faceValue(k, `${v}`);
    if (t === null) throw error('SyntaxError', `Failed to set the '${k}' property on 'FontFace': Failed to set '${v}' as a property value.`);
    faceStates.get(this).d[k] = t; if (faces.has(this)) applyFaces(); } });
}
expose('FontFace', FontFace);
/** Loads a face that is not part of the page yet; its file then is in the cache. */
async function fetchFace(f, s) {
  const l = N.fontSources(s.source);
  for (let i = 0; i < l.length; i += 3) {
    if (l[i]) { if (N.hasLocalFont(l[i + 1])) return setFace(f, 2); continue; }
    try {
      const r = await fetch(l[i + 1], { integrity: l[i + 2] });
      if (!r.ok) continue;
      const file = await r.arrayBuffer();
      if (!N.isFont(file)) continue;
      s.file = [i / 3, file];
      if (faces.has(f)) handFaces();
      return setFace(f, 2);
    } catch {}
  }
  setFace(f, 3);
}
/** Lets the page have the files of the faces that scripts have loaded, so that they can be used at once. */
function handFaces() {
  const l = [...faces].map((f) => faceStates.get(f)).filter((s) => s.file);
  if (!l.length) return;
  readFaces();
  for (const s of l) if (s.index >= 0) N.giveFace(s.index, s.file[0], s.file[1]);
}
function setFace(f, status, reason) {
  const s = faceStates.get(f);
  if (status <= s.status) return;
  s.status = status;
  if (status === 2) s.loaded.resolve(f);
  if (status === 3) s.loaded.reject(reason ?? error('NetworkError', 'A network error occurred.'));
  if (pageFonts !== null) noteFont(pageFonts, f, status);
}
const faceText = ({ id, d, source }) => `@font-face { font-family: "${d.family.trim().replace(/^["']|["']$/g, '')}"; src: ${source}; -rustium-face: ${id}; ${Object.entries(FACE).filter(([k]) => d[k] && d[k] !== FACE_DEFAULTS[k]).map(([k, n]) => `${n}: ${d[k]};`).join(' ')} }`;
function applyFaces() {
  faceSheet ??= N.newSheet('');
  N.setSheetText(faceSheet, [...faces].map((f) => faceStates.get(f)).map(faceText).join('\n'));
  applyFonts();
  handFaces();
}
/** Brings what is known up to date with the page. Returns the faces of its rules, in order. */
function readFaces() {
  const list = N.fontFaces(), all = [];
  for (const f of inUse) faceStates.get(f).index = -1;
  inUse = new Set();
  for (let i = 0; i < list.length; i += 2) {
    const text = list[i + 1], id = /^-rustium-face:\s*(\d+)$/m.exec(text)?.[1];
    let f = id === undefined ? ruleFaces.get(text) : faceById.get(+id);
    if (f === undefined) {
      if (id !== undefined) continue;
      const has = Object.fromEntries(text.split('\n').map((l) => [l.slice(0, l.indexOf(':')), l.slice(l.indexOf(':') + 1)]));
      const d = { family: has['font-family'].replace(/^["']|["']$/g, '') };
      for (const k in FACE) d[k] = has[FACE[k]] ?? FACE_DEFAULTS[k];
      ruleFaces.set(text, f = new FontFace(SECRET, d));
    }
    faceStates.get(f).index = i / 2;
    inUse.add(f);
    all.push(f);
    setFace(f, list[i]);
  }
  return all;
}
const ruleFacesNow = () => readFaces().filter((f) => faceStates.get(f).id === 0);

class FontFaceSetLoadEvent extends Event {
  #faces;
  constructor(type, d = undefined) { need(arguments, 1, 'constructor', 'FontFaceSetLoadEvent'); super(type, d); this.#faces = Object.freeze(d?.fontfaces === undefined ? [] : sequence(d.fontfaces)); }
  get fontfaces() { return this.#faces; }
}
expose('FontFaceSetLoadEvent', FontFaceSetLoadEvent);
class SnapEvent extends Event {
  #block = null; #inline = null;
  constructor(type, d) {
    need(arguments, 1, 'constructor', 'SnapEvent'); super(type, d);
    const node = (name) => {
      const n = d?.[name] ?? null;
      if (n !== null && !isA(n, 'Node')) throw new TypeError(`Failed to construct 'SnapEvent': Failed to read the '${name}' property from 'SnapEventInit': Failed to convert value to 'Node'.`);
      return n;
    };
    this.#block = node('snapTargetBlock'); this.#inline = node('snapTargetInline');
  }
  get snapTargetBlock() { return this.#block; } get snapTargetInline() { return this.#inline; }
}
expose('SnapEvent', SnapEvent);
register('snapped', (kind, at, block, inline) => N.fire(at ?? document, new SnapEvent(kind, { bubbles: at === null, snapTargetBlock: block, snapTargetInline: inline })));
class FontFaceSet extends EventTarget {
  #ready = Promise.withResolvers(); #busy = true; #watched = false;
  /** What is loading, and what has ended since loading began. */
  #loading = new Set(); #done = []; #failed = [];
  constructor(key = 0) { secret(key); super(); global.addEventListener('load', () => checkFonts(this), { once: true }); }
  /** Looks whether loading has begun or ended. */
  changed() {
    if (this.#watched) readFaces();
    const busy = N.readyState() !== 'complete' || this.#loading.size > 0;
    if (busy === this.#busy) return;
    this.#busy = busy;
    if (busy) { this.#ready = Promise.withResolvers(); return; }
    const done = this.#done, failed = this.#failed;
    this.#done = []; this.#failed = [];
    this.#ready.resolve(this);
    if (!done.length && !failed.length) return;
    setTimeout(() => {
      N.fire(this, new FontFaceSetLoadEvent('loadingdone', { fontfaces: done }));
      if (failed.length) N.fire(this, new FontFaceSetLoadEvent('loadingerror', { fontfaces: failed }));
    });
  }
  /** Learns about a new status of a face. */
  note(f, status) {
    if (status === 1) {
      if (!this.#loading.size) setTimeout(() => N.fire(this, new FontFaceSetLoadEvent('loading')));
      this.#loading.add(f);
    } else if (this.#loading.delete(f)) (status === 2 ? this.#done : this.#failed).push(f);
    if (!this.#loading.size === this.#busy) queueMicrotask(() => checkFonts(this));
  }
  watch() { this.#watch(); }
  #watch() { if (!this.#watched) { this.#watched = true; watchLayout(this); } checkFonts(this); }
  addEventListener(...a) { super.addEventListener(...a); this.#watch(); }
  get size() { return this.#all().length; }
  get status() { this.#watch(); return this.#loading.size ? 'loading' : 'loaded'; }
  get ready() { if (!(#watched in this)) return Promise.reject(new TypeError('Illegal invocation')); this.#watch(); return this.#ready.promise; }
  #all() { return [...ruleFacesNow(), ...faces]; }
  add(f) {
    const s = faceStates.get(f);
    if (!s) throw new TypeError("Failed to execute 'add' on 'FontFaceSet': parameter 1 is not of type 'FontFace'.");
    if (s.id === 0) throw error('InvalidModificationError', "Failed to execute 'add' on 'FontFaceSet': Cannot add a CSS-connected FontFace.");
    if (!faces.has(f)) { faces.add(f); faceById.set(s.id, f); applyFaces(); if (s.status === 1) noteFont(this, f, 1); this.#watch(); }
    return this;
  }
  delete(f) {
    need(arguments, 1, 'delete', 'FontFaceSet');
    const r = faces.delete(f);
    if (r) { faceById.delete(faceStates.get(f).id); applyFaces(); }
    return r;
  }
  clear() { if (faces.size) { faces.clear(); faceById.clear(); applyFaces(); } }
  has(f) { return faces.has(f) || faceStates.get(f)?.id === 0 && ruleFacesNow().includes(f); }
  #find(name, font, text = ' ') {
    const s = N.newStyle(`font: ${font}`, () => {});
    const families = s.fontFamily;
    if (!families || /^(inherit|initial|unset|revert|revert-layer)$/i.test(`${font}`.trim()) || /\bvar\(/i.test(font)) throw error('SyntaxError', `Failed to execute '${name}' on 'FontFaceSet': Could not resolve '${font}' as a font.`);
    const list = [...families.matchAll(/"([^"]*)"|'([^']*)'|([^,\s][^,]*)/g)].map((m) => (m[1] ?? m[2] ?? m[3]).trim()).join('\n');
    const all = readFaces(), found = N.facesFor(list, `${font}`, `${text}`);
    return all.length ? found.map((i) => [...inUse].find((f) => faceStates.get(f).index === i)).filter((f) => f !== undefined) : [];
  }
  check(font, text = undefined) { need(arguments, 1, 'check', 'FontFaceSet'); return this.#find('check', font, text).every((f) => faceStates.get(f).status === 2); }
  async load(font, text = undefined) { need(arguments, 1, 'load', 'FontFaceSet'); return Promise.all(this.#find('load', font, text).map((f) => f.load())); }
  forEach(f, self = undefined) { this.#all().forEach((x) => Reflect.apply(f, self, [x, x, this])); }
  values() { return this.#all().values(); } keys() { return this.values(); } entries() { return new Set(this.#all()).entries(); }
}
const checkFonts = Function.prototype.call.bind(FontFaceSet.prototype.changed);
const noteFont = Function.prototype.call.bind(FontFaceSet.prototype.note);
const watchFonts = Function.prototype.call.bind(FontFaceSet.prototype.watch);
delete FontFaceSet.prototype.watch; delete FontFaceSet.prototype.changed; delete FontFaceSet.prototype.note;
hide(FontFaceSet.prototype, Symbol.iterator, FontFaceSet.prototype.values);
N.handlers(FontFaceSet.prototype, ['loading', 'loadingdone', 'loadingerror']);
exposeStrict('FontFaceSet', FontFaceSet);

// ---- the window's objects ------------------------------------------------

const part = (i) => pageParts()[i];
class Location {
  constructor(key = 0) { secret(key); }
}
const location = new Location(SECRET);
N.seal(location);
{
  const go = (url, replace) => N.navigate(url, replace || N.readyState() !== 'complete' && N.activation() < 2);
  const set = (name) => function (v) { const p = N.setUrlPart(N.pageUrl(), name, v); if (p) go(p[HREF], false); };
  const to = (url, replace) => {
    const p = N.resolve(url, true);
    if (!p) throw error('SyntaxError', `Failed to set the 'href' property on 'Location': '${url}' is not a valid URL.`);
    go(p[HREF], replace);
  };
  let ancestorList = null;
  const members = {
    get href() { return N.pageUrl(); }, set href(v) { to(v, false); },
    get origin() { return part(ORIGIN); },
    get protocol() { return part(PROTOCOL); }, set protocol(v) { set('protocol')(v); },
    get host() { return part(HOST); }, set host(v) { set('host')(v); },
    get hostname() { return part(HOSTNAME); }, set hostname(v) { set('hostname')(v); },
    get port() { return part(PORT); }, set port(v) { set('port')(v); },
    get pathname() { return part(PATHNAME); }, set pathname(v) { set('pathname')(v); },
    get search() { return part(SEARCH); }, set search(v) { set('search')(v); },
    get hash() { return part(HASH); },
    set hash(v) { const p = N.setUrlPart(N.pageUrl(), 'hash', v); if (p && p[HASH] !== part(HASH)) go(p[HASH] ? p[HREF] : `${p[HREF]}#`, false); },
    assign(url) { need(arguments, 1, 'assign', 'Location'); to(url, false); },
    replace(url) { need(arguments, 1, 'replace', 'Location'); to(url, true); },
    reload() { N.go(0); },
    toString() { return N.pageUrl(); },
    get ancestorOrigins() {
      const l = N.ancestors();
      if (!ancestorList || l.length !== ancestorList[0]) ancestorList = [l.length, wrapNames(new DOMStringList(SECRET, l))];
      return ancestorList[1];
    },
  };
  for (const k of Reflect.ownKeys(members)) {
    const d = Object.getOwnPropertyDescriptor(members, k);
    if ('writable' in d) d.writable = false;
    for (const w of ['get', 'set', 'value']) {
      const f = d[w];
      if (typeof f !== 'function') continue;
      d[w] = { f(...a) {
        if (this === location) return Reflect.apply(f, this, a);
        // The location of another origin says so itself.
        if (typeof this === 'object' && this !== null) Object.getOwnPropertyDescriptor(this, 'hash');
        throw new TypeError('Illegal invocation');
      } }.f;
      Object.defineProperties(d[w], { name: { value: f.name, configurable: true }, length: { value: f.length, configurable: true } });
    }
    Object.defineProperty(location, k, { ...d, configurable: false, enumerable: true });
  }
  Object.defineProperty(location, 'valueOf', { value: Object.prototype.valueOf });
  Object.defineProperty(location, Symbol.toPrimitive, { value: undefined });
}
N.lock(location); N.keepProto(global.Window?.prototype);
expose('Location', Location);

const states = new Map();
let stateId = 0, state = null;
class History {
  constructor(key = 0) { secret(key); }
  get length() { return N.historyLength(); }
  get state() { return state; }
  get scrollRestoration() { return this === history ? restoration : 'auto'; }
  set scrollRestoration(v) { if (v === 'auto' || v === 'manual') { restoration = v; N.scrollMode(v === 'manual'); } }
  go(n = 0) { N.go(Number(n) | 0); }
  back() { N.go(-1); }
  forward() { N.go(1); }
  #change(name, data, url, replace) {
    const here = pageParts();
    let href = here[HREF];
    if (url !== undefined && url !== null && `${url}` !== '') {
      const p = N.resolve(url);
      if (!p) throw error('SecurityError', `Failed to execute '${name}' on 'History': A history state object with URL '${url}' cannot be created in a document with origin '${here[ORIGIN]}' and URL '${here[HREF]}'.`);
      const same = [PROTOCOL, USERNAME, PASSWORD, HOST].every((i) => p[i] === here[i]) && (here[PROTOCOL] !== 'file:' || p[PATHNAME] === here[PATHNAME]);
      if (!same) throw error('SecurityError', `Failed to execute '${name}' on 'History': A history state object with URL '${p[HREF]}' cannot be created in a document with origin '${here[ORIGIN]}' and URL '${here[HREF]}'.`);
      href = p[HREF];
    }
    if (!isCurrentPage()) throw error('SecurityError', `Failed to execute '${name}' on 'History': May not use a History object associated with a Document that is not fully active`);
    const value = clone(data === undefined ? null : data, [], `'${name}' on 'History'`), packed = pack(value, [], `'${name}' on 'History'`);
    if (navigating({ type: replace ? 'replace' : 'push', url: href, same: true, classic: { value, packed } }) === 1) changeUrl(href, replace, value, packed);
  }
  pushState(data, title, url = null) { need(arguments, 2, 'pushState', 'History'); this.#change('pushState', data, url, false); }
  replaceState(data, title, url = null) { need(arguments, 2, 'replaceState', 'History'); this.#change('replaceState', data, url, true); }
}
let restoration = 'auto';
exposeStrict('History', History);
const history = new History(SECRET);
register('stored', (local, key, oldValue, newValue, url) => { N.fire(global, new global.StorageEvent('storage', { key, oldValue, newValue, url, storageArea: N.storage(local) })); });
register('giveState', (list, id) => { [state] = unpack(list); states.set(stateId = id, state); });
register('hashChanged', (oldURL, newURL) => {
  setTimeout(() => N.fire(global, new global.HashChangeEvent('hashchange', { oldURL, newURL })));
});

class Navigator {
  constructor(key = 0) { secret(key); }
  get userAgent() { return N.userAgent(); }
  get appVersion() { return N.userAgent().replace(/^Mozilla\//, ''); }
  get appName() { return 'Netscape'; } get appCodeName() { return 'Mozilla'; } get product() { return 'Gecko'; } get productSub() { return '20030107'; }
  get platform() { return 'Win32'; } get vendor() { return ''; } get vendorSub() { return ''; }
  get language() { return 'en-US'; } get languages() { return LANGUAGES; }
  get onLine() { return true; } get cookieEnabled() { return true; } get doNotTrack() { return null; } get webdriver() { return false; }
  get hardwareConcurrency() { return 8; } get deviceMemory() { return 8; } get maxTouchPoints() { return 0; } get pdfViewerEnabled() { return false; }
  get userActivation() { return ACTIVATION; }
  javaEnabled() { return false; }
  sendBeacon(url, data = null) {
    if (this !== navigator) throw new TypeError('Illegal invocation');
    need(arguments, 1, 'sendBeacon', 'Navigator');
    const how = "Failed to execute 'sendBeacon' on 'Navigator'", parts = N.url(usv(url), N.baseUrl());
    if (!parts || !/^https?:$/.test(parts[PROTOCOL])) throw new TypeError(`${how}: ${parts ? 'Beacons are only supported over HTTP(S).' : 'The URL argument is ill-formed or unsupported.'}`);
    const b = toBody(data), size = b.bytes?.length ?? 0;
    if (b.stream) throw new TypeError(`${how}: sendBeacon cannot have a ReadableStream body.`);
    if (keptBytes + size > 65536) return false;
    const headers = b.type ? [['content-type', b.type]] : [];
    errand({ initiator: 'beacon', parts, method: 'POST', headers, body: b.bytes, mode: headers.every(isSafe) ? 'no-cors' : 'cors', credentials: 'include' });
    return true;
  }
  vibrate() { return false; }
  registerProtocolHandler(scheme, url) { need(arguments, 2, 'registerProtocolHandler', 'Navigator'); }
}
/** Tells the addresses in `ping` that a link was followed. */
register('ping', (to, list) => {
  for (const u of list.split(/[\t\n\f\r ]+/)) {
    const parts = u && N.url(u, N.baseUrl());
    if (!parts || !/^https?:$/.test(parts[PROTOCOL])) continue;
    const near = parts[ORIGIN] === location.origin, headers = [['content-type', 'text/ping'], ['ping-to', to]];
    if (near || location.protocol !== 'https:') headers.push(['ping-from', location.href.replace(/#.*/, '')]);
    errand({ initiator: 'ping', parts, method: 'POST', headers, body: new TextEncoder().encode('PING'), mode: 'no-cors', credentials: 'include', policy: 'no-referrer' });
  }
});
const LANGUAGES = Object.freeze(['en-US', 'en']);
class UserActivation {
  constructor(key = 0) { secret(key); }
  get hasBeenActive() { return N.activation() > 0; }
  get isActive() { return N.activation() === 2; }
}
exposeStrict('UserActivation', UserActivation);
const ACTIVATION = new UserActivation(SECRET);
class Clipboard extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  async writeText(data) { onClipboard(this); need(arguments, 1, 'writeText', 'Clipboard'); return devicePart().clipWriteText(`${data}`); }
  async readText() { onClipboard(this); return devicePart().clipText(); }
  async write(data) { onClipboard(this); need(arguments, 1, 'write', 'Clipboard'); return devicePart().clipWrite(data); }
  async read(formats = undefined) { onClipboard(this); return devicePart().clipRead(formats); }
}
Object.defineProperty(Clipboard.prototype.read, 'length', { value: 0, configurable: true });
const onClipboard = (o) => { if (o !== CLIPBOARD) throw new TypeError('Illegal invocation'); };
N.handlers(Clipboard.prototype, ['clipboardchange']);
expose('Clipboard', Clipboard);
const CLIPBOARD = new Clipboard(SECRET);
class PermissionStatus extends EventTarget { #n; constructor(key = 0, n) { secret(key); super(); this.#n = n; } get name() { return this.#n; } get state() { const p = POLICED[this.#n]; return p && !N.allows(p) ? 'denied' : consent[this.#n]; } }
N.handlers(PermissionStatus.prototype, ['change']);
expose('PermissionStatus', PermissionStatus);
class Permissions { constructor(key = 0) { secret(key); } async query(permissionDesc) {
  if (this !== PERMISSIONS) throw new TypeError('Illegal invocation');
  need(arguments, 1, 'query', 'Permissions');
  if (N.isPage() && !N.isActive()) throw error('InvalidStateError', "Failed to execute 'query' on 'Permissions': The document is not fully active.");
  if (permissionDesc === null || typeof permissionDesc !== 'object') throw new TypeError("Failed to execute 'query' on 'Permissions': parameter 1 is not of type 'object'.");
  let { name } = permissionDesc;
  if (name === undefined) throw new TypeError("Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined.");
  name = `${name}`;
  // This one has more to it, which is read together with the name again.
  if (name === 'midi') name = `${permissionDesc.name}`;
  if (!Object.hasOwn(consent, name)) throw new TypeError(`Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': The provided value '${name}' is not a valid enum value of type PermissionName.`);
  if (name === 'push' && !permissionDesc.userVisibleOnly) throw error('NotSupportedError', "Failed to execute 'query' on 'Permissions': Push Permission without userVisibleOnly:true isn't supported yet.");
  const s = new PermissionStatus(SECRET, name);
  permissionsSeen.add(s);
  return s;
} }
/** Names that rules for features have for permissions. */
const POLICED = { __proto__: null, geolocation: 'geolocation', camera: 'camera', microphone: 'microphone', midi: 'midi', 'clipboard-read': 'clipboard-read', 'clipboard-write': 'clipboard-write', 'screen-wake-lock': 'screen-wake-lock', 'idle-detection': 'idle-detection', accelerometer: 'accelerometer', gyroscope: 'gyroscope', magnetometer: 'magnetometer', 'display-capture': 'display-capture', 'local-fonts': 'local-fonts', 'window-management': 'window-management', 'speaker-selection': 'speaker-selection' };
expose('Permissions', Permissions);
const PERMISSIONS = new Permissions(SECRET), permissionsSeen = new Set();
exposeStrict('Navigator', Navigator);
const navigator = new Navigator(SECRET);

/** Lets the attributes of a class work with its only object alone. */
function single(cls, one) {
  for (const [k, d] of Object.entries(Object.getOwnPropertyDescriptors(cls.prototype))) {
    if (!d.get || d.set) continue;
    const { get } = d;
    Object.defineProperty(cls.prototype, k, { ...d, get: Object.getOwnPropertyDescriptor({ get [k]() { if (this !== one) throw new TypeError('Illegal invocation'); return get.call(this); } }, k).get });
  }
  return one;
}
class ScreenOrientation extends EventTarget { constructor(key = 0) { secret(key); super(); } get angle() { return 0; } get type() { return 'landscape-primary'; } async lock() { throw error('NotSupportedError', 'screen.orientation.lock() is not available on this device.'); } unlock() {} }
N.handlers(ScreenOrientation.prototype, ['change']);
expose('ScreenOrientation', ScreenOrientation);
const orientation = single(ScreenOrientation, new ScreenOrientation(SECRET));
/** The sizes of screens that are not simply the one of the page. */
const screenStates = new WeakMap();
class Screen extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  get width() { return screenStates.get(this)?.width ?? (N.window('closed') ? 0 : Math.round(N.viewport()[6])); } get height() { return screenStates.get(this)?.height ?? (N.window('closed') ? 0 : Math.round(N.viewport()[7])); }
  get availWidth() { return screenStates.get(this)?.availWidth ?? this.width; } get availHeight() { return screenStates.get(this)?.availHeight ?? this.height; } get availLeft() { return screenStates.get(this)?.availLeft ?? 0; } get availTop() { return screenStates.get(this)?.availTop ?? 0; }
  get colorDepth() { return 24; } get pixelDepth() { return 24; } get orientation() { return orientation; }
}
if (global.isSecureContext) { extend(Screen.prototype, { get isExtended() { return N.allows('window-management') && N.screens().length > 11; } }); N.handlers(Screen.prototype, ['change']); }
expose('Screen', Screen);
const screen = single(Screen, new Screen(SECRET));
class BarProp { constructor(key = 0) { secret(key); } get visible() { return !N.window('popup'); } }
exposeStrict('BarProp', BarProp);
const BARS = Array.from({ length: 6 }, () => new BarProp(SECRET));
class VisualViewport extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  get width() { return N.viewport()[0]; } get height() { return N.viewport()[1]; } get scale() { return 1; } get offsetLeft() { return 0; } get offsetTop() { return 0; }
  get pageLeft() { return N.viewport()[4]; } get pageTop() { return N.viewport()[5]; }
}
N.handlers(VisualViewport.prototype, ['resize', 'scroll', 'scrollend']);
expose('VisualViewport', VisualViewport);
const visualViewport = single(VisualViewport, new VisualViewport(SECRET));

// ---- the console ---------------------------------------------------------

{
  const counts = new Map(), timers = new Map();
  let depth = 0;
  const show = (v) => typeof v === 'string' ? v : v instanceof Error ? N.errorText(v) : N.describe(v);
  const format = (args) => {
    args = [...args];
    if (typeof args[0] === 'string' && args[0].includes('%') && args.length > 1) {
      let i = 1;
      const s = args[0].replace(/%([sdifoOc%])/g, (m, c) => {
        if (c === '%') return '%';
        if (i >= args.length) return m;
        const v = args[i++];
        if (c === 'c') return '';
        if (c === 'd' || c === 'i') return typeof v === 'symbol' ? 'NaN' : `${parseInt(v)}`;
        if (c === 'f') return typeof v === 'symbol' ? 'NaN' : `${parseFloat(v)}`;
        return c === 's' ? typeof v === 'string' ? v : show(v) : show(v);
      });
      args = [s, ...args.slice(i)];
    }
    return args.map(show).join(' ');
  };
  const put = (level, args) => { const s = format(args); N.log(level, depth ? s.split('\n').map((l) => '  '.repeat(depth) + l).join('\n') : s); };
  const time = (k) => `${k}: ${Math.round((N.now() - timers.get(k)) * 1000) / 1000} ms`;
  const c = extend({}, {
    log(...a) { put('log', a); }, info(...a) { put('info', a); }, debug(...a) { put('debug', a); },
    warn(...a) { put('warning', a); }, error(...a) { put('error', a); },
    dir(v) { put('log', [v]); }, dirxml(...a) { put('log', a); },
    table(v) { put('log', [v]); },
    trace(...a) { put('log', ['Trace:', ...a]); },
    assert(ok = false, ...a) { if (!ok) put('error', ['Assertion failed:', ...a]); },
    clear() {},
    count(k = 'default') { k = `${k}`; counts.set(k, (counts.get(k) ?? 0) + 1); put('log', [`${k}: ${counts.get(k)}`]); },
    countReset(k = 'default') { counts.set(`${k}`, 0); },
    group(...a) { if (a.length) put('log', a); depth++; }, groupCollapsed(...a) { if (a.length) put('log', a); depth++; }, groupEnd() { if (depth) depth--; },
    time(k = 'default') { k = `${k}`; if (!timers.has(k)) timers.set(k, N.now()); },
    timeLog(k = 'default', ...a) { k = `${k}`; if (timers.has(k)) put('log', [time(k), ...a]); },
    timeEnd(k = 'default') { k = `${k}`; if (timers.has(k)) { put('log', [time(k)]); timers.delete(k); } },
    timeStamp() {}, profile() {}, profileEnd() {}, context() { return c; },
  });
  Object.defineProperty(c, Symbol.toStringTag, { value: 'console', configurable: true });
  hide(global, 'console', c);
}

// ---- the window ----------------------------------------------------------

let status = '';
/** This window as pages know it, which for frames is not the global object. */
const win = N.window('self');
const named = (how, name, f) => Object.defineProperty(how === 'set' ? ({ f(v) { return f.call(this, v); } }).f : ({ f() { return f.call(this); } }).f, 'name', { value: `${how} ${name}`, configurable: true });
/** Members of windows work with nothing else. */
function windowOnly(t) {
  if (t === null || t === win || t === global || typeof t === 'object' && t.window === t) return;
  throw new TypeError('Illegal invocation');
}
const scrolling = (how) => function (...a) { try { windowOnly(this ?? win); } catch (e) { return Promise.reject(e); } return how(...a); };
/** The same for the members of windows, apart from those that promise something. */
const onWindows = (members) => {
  for (const [k, d] of Object.entries(Object.getOwnPropertyDescriptors(members))) {
    if (k.startsWith('scroll')) continue;
    for (const w of ['get', 'set', 'value']) {
      const f = d[w];
      if (typeof f !== 'function') continue;
      d[w] = { f(...a) { if (this !== win && this !== undefined) windowOnly(this); return Reflect.apply(f, this, a); } }.f;
      Object.defineProperties(d[w], { name: { value: w === 'value' ? k : `${w} ${k}`, configurable: true }, length: { value: w === 'get' ? 0 : w === 'set' ? 1 : f.length, configurable: true } });
    }
    Object.defineProperty(members, k, d);
  }
  return members;
};
/** Attributes that pages may replace by assigning to them. */
function replaceable(name, get) {
  const own = get;
  get = (t) => { if (t !== undefined && t !== global) windowOnly(t); return own(); };
  Object.defineProperty(global, name, {
    get: named('get', name, function () { return get(this); }), enumerable: true, configurable: true,
    set: named('set', name, function (v) { windowOnly(this ?? win); Object.defineProperty(global, name, { value: v, writable: true, enumerable: true, configurable: true }); }),
  });
}
const view = (i) => () => N.viewport()[i];
for (const [name, get] of Object.entries({
  self: () => win, frames: () => win, parent: () => N.window('parent'),
  innerWidth: () => Math.round(N.viewport()[0]), innerHeight: () => Math.round(N.viewport()[1]),
  outerWidth: () => Math.round(N.viewport()[0]), outerHeight: () => Math.round(N.viewport()[1]) + (N.window('floats') ? 0 : 78),
  devicePixelRatio: view(2), scrollX: view(4), scrollY: view(5), pageXOffset: view(4), pageYOffset: view(5),
  screenX: () => N.window('left'), screenY: () => N.window('top edge'), screenLeft: () => N.window('left'), screenTop: () => N.window('top edge'),
  screen: () => screen, performance: () => performance, visualViewport: () => visualViewport, length: () => N.window('length'),
  origin: () => origin(), locationbar: () => BARS[0], menubar: () => BARS[1], personalbar: () => BARS[2], scrollbars: () => BARS[3], statusbar: () => BARS[4], toolbar: () => BARS[5],
  external: () => external, clientInformation: () => navigator,
})) replaceable(name, get);
const scrollPage = scrolling((...a) => N.scrollTo(...a)), scrollPageBy = scrolling((...a) => N.scrollBy(...a));
const external = Object.freeze({ AddSearchProvider() {}, IsSearchProviderInstalled() {} });
let asking = false;
const fixed = (name, get, set) => Object.defineProperty(global, name, { get, set, enumerable: true, configurable: false });
{
  const { get: window } = Object.getOwnPropertyDescriptor({
    // `windowOnly` looks at this member itself.
    get window() {
      if (this !== win && this !== undefined && this !== global && !asking) { asking = true; try { windowOnly(this); } finally { asking = false; } }
      return win;
    },
  }, 'window');
  const d = Object.getOwnPropertyDescriptors(onWindows({ get document() { return document; } }));
  Object.assign(d, Object.getOwnPropertyDescriptors(onWindows({ get top() { return N.window('top'); }, get location() { return location; }, set location(v) { location.href = v; } })));
  fixed('window', window);
  for (const [k, { get, set }] of Object.entries(d)) fixed(k, get, set);
  N.constant('window', win);
  N.constant('document', document);
}
/** Of all windows, scripts may only change the size of those that float above the others. */
const resizeFloat = (how, w, h) => {
  if (!N.window('floats') || global.top !== global.self) return;
  if (N.activation() < 2) throw error('NotAllowedError', `Failed to execute '${how}' on 'Window': ${how}() requires user activation in document picture-in-picture`);
  N.useActivation();
  N.floatSize(w, h);
};
const windowFeatures = (s) => {
  const out = new Map();
  for (const [, name, value = ''] of s.toLowerCase().matchAll(/([^\t\n\f\r =,]+)(?:[\t\n\f\r ]*=[\t\n\f\r =]*([^\t\n\f\r =,]*))?/g))
    out.set(name, value === '' || value === 'yes' || value === 'true' ? 1 : parseInt(value, 10) || 0);
  return out;
};
/** Whether the user may be kept from all else. Those that ask again and again are ignored. */
let asked = [];
const mayAsk = () => {
  if (!N.permits('allow-modals') || !N.isActive()) return false;
  const time = N.now();
  asked = asked.filter((t) => time - t < 10000);
  return asked.push(time) <= 20;
};
extend(global, onWindows({
  get name() { return N.windowName(); }, set name(v) { N.windowName(v); },
  get status() { return status; }, set status(v) { status = `${v}`; },
  get opener() { return N.window.call(this ?? win, 'opener'); },
  set opener(v) { if (v === null) N.window.call(this ?? win, 'disown'); else Object.defineProperty(this ?? global, 'opener', { value: v, writable: true, enumerable: true, configurable: true }); },
  get closed() { return N.window('closed'); },
  get frameElement() { return N.window('element'); },
  get history() { return history; },
  get navigator() { return navigator; },
  get customElements() { return customElements; },
  get crypto() { return lazily(21).crypto; },
  get isSecureContext() { return N.isSecure(); },
  get crossOriginIsolated() { return N.isIsolated(); },
  get credentialless() { return N.isAlone(); },
  get originAgentCluster() { return origin() === 'null' || global.isSecureContext && N.isKeyed(); },
  get localStorage() { return N.storage(true); },
  get sessionStorage() { return N.storage(false); },
  alert(message = '') { message = `${message}`; if (mayAsk() && N.ask('alert', message, '') === undefined) N.log('info', `alert: ${message}`); },
  confirm(message = '') { message = `${message}`; if (!mayAsk()) return false; const r = N.ask('confirm', message, ''); if (r === undefined) N.log('info', `confirm: ${message}`); return typeof r === 'string'; },
  prompt(message = '', value = '') { message = `${message}`; value = `${value}`; if (!mayAsk()) return null; const r = N.ask('prompt', message, value); if (r === undefined) N.log('info', `prompt: ${message}`); return r ?? null; },
  print() {}, stop() { if (navigationObject) abortNavigation(); N.stop(); }, focus() { N.focusWindow(); }, blur() {}, close() { N.close(); },
  open(url = '', target = '_blank', features = '') {
    let p = null;
    if ((url = `${url}`) !== '') {
      p = N.resolve(url, true);
      if (!p) throw error('SyntaxError', `Failed to execute 'open' on 'Window': Unable to open a window with invalid URL '${url}'.`);
    }
    const f = windowFeatures(`${features}`), on = (k) => f.has(k) && f.get(k) !== 0;
    const size = (...names) => { const k = names.find((n) => f.get(n)); return k ? Math.max(100, f.get(k)) : null; };
    const w = size('width', 'innerwidth'), h = size('height', 'innerheight');
    const quiet = on('noreferrer');
    for (const [k, o] of [['screenx', 'left'], ['screeny', 'top'], ['innerwidth', 'width'], ['innerheight', 'height']]) if (f.has(k) && !f.has(o)) f.set(o, f.get(k));
    const has = (k, other) => f.has(k) ? f.get(k) !== 0 : other, some = (a, b) => has(a, false) || has(b, false);
    const popup = !quiet && !on('noopener') && (f.has('popup') ? on('popup') : f.size > (f.has('noopener') + f.has('noreferrer')) && !(some('location', 'toolbar') && has('menubar', false) && has('resizable', true) && has('scrollbars', false) && has('status', false)));
    return N.open(p && p[HREF], `${target}`, (quiet || on('noopener') ? 1 : 0) | (quiet ? 2 : 0) | (popup ? 4 : 0), w ?? (h && global.innerWidth), h ?? (w && global.innerHeight), f.get('left') ?? 0, f.get('top') ?? 0);
  },
  postMessage(message, target = '/', transfer = undefined) {
    need(arguments, 1, 'postMessage', 'Window');
    N.post(message, target, transfer);
  },
  matchMedia(query) { windowOnly(this ?? win); need(arguments, 1, 'matchMedia', 'Window'); return new MediaQueryList(SECRET, `${query}`); },
  scroll(...a) { return scrollPage.call(this, ...a); }, scrollTo(...a) { return scrollPage.call(this, ...a); }, scrollBy(...a) { return scrollPageBy.call(this, ...a); },
  moveTo(x, y) { windowOnly(this ?? win); need(arguments, 2, 'moveTo', 'Window'); }, moveBy(x, y) { windowOnly(this ?? win); need(arguments, 2, 'moveBy', 'Window'); }, resizeTo(width, height) { windowOnly(this ?? win); need(arguments, 2, 'resizeTo', 'Window'); resizeFloat('resizeTo', width | 0, height | 0); }, resizeBy(x, y) { windowOnly(this ?? win); need(arguments, 2, 'resizeBy', 'Window'); const v = N.viewport(); resizeFloat('resizeBy', Math.round(v[0]) + (x | 0), Math.round(v[1]) + (y | 0)); }, captureEvents() {}, releaseEvents() {},
  find(string = '', caseSensitive = false, backwards = false, wrap = false, wholeWord = false) {
    windowOnly(this ?? win);
    return N.findText(`${string}`, !!caseSensitive, !!backwards, !!wrap, !!wholeWord);
  },
}));
// This runs in the window that sends a message, and the next one in the other.
register('packMessage', (message, target = '/', transfer) => {
  if (target !== null && typeof target === 'object') ({ targetOrigin: target = '/', transfer } = target);
  if (target !== '*' && target !== '/') {
    const p = N.url(`${target}`);
    if (!p) throw error('SyntaxError', `Failed to execute 'postMessage' on 'Window': Invalid target origin '${target}' in a call to 'postMessage'.`);
    target = p[ORIGIN];
  }
  const how = "'postMessage' on 'Window'";
  if (transfer === null) throw new TypeError(`Failed to execute ${how}: The provided value cannot be converted to a sequence.`);
  return [target, pack(message, transfers(transfer, how), how)];
});
register('postMessage', (source, from, target, list) => {
  if (target !== '*' && target !== (target === '/' ? '/' : N.origin()) || target === '/' && from !== N.originKey()) return;
  setTimeout(() => arrived(global, list, from, source));
});
for (const k of ['HTMLIFrameElement', 'HTMLFrameElement', 'HTMLObjectElement', 'HTMLEmbedElement']) {
  const own = {
    get contentWindow() { return N.contentWindow(this); },
    get contentDocument() { return N.contentDocument(this); },
    getSVGDocument() { const d = N.contentDocument(this); return d?.contentType === 'image/svg+xml' ? d : null; },
  };
  if (k === 'HTMLFrameElement') delete own.getSVGDocument;
  if (k === 'HTMLEmbedElement') { delete own.contentWindow; delete own.contentDocument; }
  extend(global[k].prototype, own);
}
Object.defineProperty(global, Symbol.toStringTag, { value: 'Window', configurable: true });

// ---- custom elements -----------------------------------------------------

const RESERVED = new Set(['annotation-xml', 'color-profile', 'font-face', 'font-face-src', 'font-face-uri', 'font-face-format', 'font-face-name', 'missing-glyph']);
const validName = (n) => /^[a-z][^A-Z\0\t\n\f\r />]*$/.test(n) && n.includes('-') && !RESERVED.has(n);
const isConstructor = (f) => { try { Reflect.construct(new Proxy(f, { construct() { return {}; } }), []); return true; } catch { return false; } };
const REACTIONS = ['connectedCallback', 'disconnectedCallback', 'connectedMoveCallback', 'adoptedCallback', 'attributeChangedCallback'];
const FORM_REACTIONS = ['formAssociatedCallback', 'formResetCallback', 'formDisabledCallback', 'formStateRestoreCallback'];
class CustomElementRegistry {
  #id; #names = new Map(); #constructors = new Map(); #waiting = new Map(); #running = false;
  constructor(key) { this.#id = N.newRegistry(this, key === SECRET); }
  define(name, ctor, options = {}) {
    need(arguments, 2, 'define', 'CustomElementRegistry');
    const say = (m) => `Failed to execute 'define' on 'CustomElementRegistry': ${m}`;
    const fail = (kind, m) => { throw error(kind, say(m)); };
    name = `${name}`;
    if (!callable(ctor)) throw new TypeError(say("parameter 2 is not of type 'Function'."));
    if (options !== null && typeof options !== 'object' && !callable(options)) throw new TypeError(say("The provided value is not of type 'ElementDefinitionOptions'."));
    let base = options?.extends;
    if (base !== undefined) base = `${base}`;
    if (!isConstructor(ctor)) throw new TypeError(say('The provided value is not a constructor.'));
    if (!validName(name)) fail('SyntaxError', `"${name}" is not a valid custom element name`);
    if (this.#names.has(name)) fail('NotSupportedError', `the name "${name}" has already been used with this registry`);
    if (this.#constructors.has(ctor)) fail('NotSupportedError', 'this constructor has already been used with this registry');
    let local = name;
    if (base !== undefined) {
      if (this !== customElements) fail('NotSupportedError', 'customized built-in elements cannot be defined in a scoped registry');
      local = base;
      if (validName(local)) fail('NotSupportedError', `"${local}" is a valid custom element name`);
      if (N.isUnknown(local)) fail('NotSupportedError', `"${local}" is an HTMLUnknownElement`);
    }
    if (this.#running) fail('NotSupportedError', 'an element is already being defined');
    this.#running = true;
    let observed = [], disabled = [], associated = false;
    const calls = {};
    try {
      const proto = ctor.prototype;
      if (proto === null || (typeof proto !== 'object' && !callable(proto))) throw new TypeError(say('constructor prototype is not an object'));
      const get = (k) => { const f = proto[k]; if (f !== undefined && !callable(f)) throw new TypeError(say(`"${k}" is not a callable object`)); calls[k] = f; };
      REACTIONS.forEach(get);
      if (calls.attributeChangedCallback) { const o = ctor.observedAttributes; if (o !== undefined) observed = sequence(o).map(String); }
      const d = ctor.disabledFeatures; if (d !== undefined) disabled = sequence(d).map(String);
      associated = !!ctor.formAssociated;
      if (associated) FORM_REACTIONS.forEach(get);
    } finally { this.#running = false; }
    this.#names.set(name, ctor); this.#constructors.set(ctor, name);
    const list = ['connectedCallback', 'disconnectedCallback', 'adoptedCallback', 'attributeChangedCallback', 'connectedMoveCallback', 'formAssociatedCallback', 'formResetCallback', 'formDisabledCallback'].map((k) => calls[k]);
    const waits = this.#waiting.get(name);
    this.#waiting.delete(name);
    N.defineElement(this.#id, name, local, ctor, observed, list, disabled.includes('shadow'), disabled.includes('internals'), associated);
    waits?.resolve(ctor);
  }
  get(name) { return this.#names.get(`${name}`); }
  getName(ctor) {
    if (!callable(ctor)) throw new TypeError("Failed to execute 'getName' on 'CustomElementRegistry': parameter 1 is not of type 'Function'.");
    return this.#constructors.get(ctor) ?? null;
  }
  whenDefined(name) {
    name = `${name}`;
    if (!validName(name)) return Promise.reject(error('SyntaxError', `Failed to execute 'whenDefined' on 'CustomElementRegistry': Invalid element name: "${name}"`));
    if (this.#names.has(name)) return Promise.resolve(this.#names.get(name));
    if (!this.#waiting.has(name)) this.#waiting.set(name, Promise.withResolvers());
    return this.#waiting.get(name).promise;
  }
  upgrade(root) { N.upgradeTree(root); }
  initialize(root) { N.registryInitialize(this.#id, root); }
}
Object.defineProperty(CustomElementRegistry, 'length', { value: 0, configurable: true });
exposeStrict('CustomElementRegistry', CustomElementRegistry);
const customElements = new CustomElementRegistry(SECRET);

// ---- parsing and serialising ---------------------------------------------

const parserHomes = (N.shared().parsers ??= new WeakMap());
class DOMParser {
  constructor() { parserHomes.set(this, N.pageUrl); }
  parseFromString(text, type) {
    need(arguments, 2, 'parseFromString', 'DOMParser');
    if (!isTrusted('TrustedHTML', text)) text = `${text}`;
    type = `${type}`;
    let key = null;
    if (type === 'text/html') {
      const [t, o] = compliantMarkup(text, {}, 'DOMParser parseFromString', false);
      text = t; key = settleOptions(o, false).key;
    }
    else text = trustedText('TrustedHTML', text, 'DOMParser parseFromString');
    const home = parserHomes.get(this);
    if (!home) throw new TypeError('Illegal invocation');
    const done = (d) => { N.documentUrl(d, home()); return d; };
    if (type === 'text/html') return done(N.parseHTML(text, false, key));
    if (!['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'].includes(type))
      throw new TypeError(`Failed to execute 'parseFromString' on 'DOMParser': The provided value '${type}' is not a valid enum value of type SupportedType.`);
    const d = N.parseXML(text, type);
    if (typeof d !== 'string') return done(d);
    const e = N.parseXML('<html xmlns="http://www.w3.org/1999/xhtml"><body><parsererror style="display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black"><h3>This page contains the following errors:</h3><div style="font-family:monospace;font-size:12px"></div><h3>Below is a rendering of the page up to the first error.</h3></parsererror></body></html>', type);
    e.querySelector('div').textContent = d;
    return done(e);
  }
}
expose('DOMParser', DOMParser);
class XMLSerializer { serializeToString(n) { if (!isA(n, 'Node')) throw new TypeError("Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'."); return n instanceof Attr ? '' : N.serializeXML(n); } }
exposeStrict('XMLSerializer', XMLSerializer);
register('parseJSON', (s) => JSON.parse(s));
register('keepText', (s) => s);
register('parseSheet', (s, baseURL) => { const x = new CSSStyleSheet({ baseURL }); x.replaceSync(s); return x; });
register('importMap', (s) => {
  const m = JSON.parse(s), out = [];
  const add = (scope, map) => { for (const k of Object.keys(map ?? {})) if (k) out.push(scope, k, typeof map[k] === 'string' ? map[k] : ''); };
  add(null, m.imports);
  for (const k of Object.keys(m.scopes ?? {})) add(k, m.scopes[k]);
  for (const k of Object.keys(m.integrity ?? {})) if (typeof m.integrity[k] === 'string') out.push(true, k, m.integrity[k]);
  return out;
});

class NodeFilter { constructor(key = 0) { secret(key); } }
constants(NodeFilter, { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048 });
{
  // It has no objects, so it is a plain function without a prototype.
  const only = { NodeFilter() { throw new TypeError('Illegal constructor'); } }.NodeFilter;
  constants(only, Object.fromEntries(Object.entries(NodeFilter)));
  if (N.isPage()) Object.defineProperty(global, 'NodeFilter', { value: only, writable: true, enumerable: false, configurable: true });
}

