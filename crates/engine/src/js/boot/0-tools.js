(function (N, global) {
'use strict';
// The parts of the web platform that can be built from simpler ones. `N` has
// the natives of the engine. Pages can change what is on the global object, so
// everything needed later is taken from it here.
const { Object, Array, String, Number, Math, JSON, Promise, Map, Set, WeakMap, WeakSet, Symbol, TypeError, RangeError,
  SyntaxError, Error, Date, RegExp, Uint8Array, ArrayBuffer, DataView, Reflect, DOMException, Event, CustomEvent, EventTarget,
  Node, Element, HTMLElement, Document, ShadowRoot, MessageEvent, ProgressEvent, isFinite, parseInt, parseFloat,
  encodeURIComponent, decodeURIComponent, queueMicrotask, setTimeout, clearTimeout } = global;
const document = N.document();
const own = Object.prototype.hasOwnProperty;
const has = (o, k) => own.call(o, k);
const SECRET = Symbol('secret');
const iteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));

/** What each realm can do with its own objects, by the prototypes of its
 * classes: objects of one can be used in another. */
const HOME = { copied: [], movable: [], classes: { __proto__: null } }, homes = (N.shared().homes ??= new WeakMap());
const homeOf = (o) => { for (let p = o; p; p = Object.getPrototypeOf(p)) { const h = homes.get(p); if (h) return h; } return HOME; };
/** Whether something is of a class, of whatever realm. */
const isA = (o, name) => { if (o === null || typeof o !== 'object') return false; const c = homeOf(o).classes[name]; return !!c && o instanceof c; };

const platform = new WeakSet();
/** Whether an object is of one of the classes made here. */
const isPlatform = (v) => { while ((v = Object.getPrototypeOf(v))) if (platform.has(v)) return true; return false; };
/** Makes a class look like one of the platform's own and shows it to pages. */
function expose(name, cls, { hidden = false, alias = [] } = {}) {
  const proto = cls.prototype;
  platform.add(proto); homes.set(proto, HOME); HOME.classes[name] = cls;
  for (const [o, skip] of [[proto, 'constructor'], [cls, 'prototype']]) {
    for (const k of Object.getOwnPropertyNames(o)) {
      if (k === skip || o === cls && (k === 'name' || k === 'length')) continue;
      const d = Object.getOwnPropertyDescriptor(o, k);
      if (d.configurable && !d.enumerable) Object.defineProperty(o, k, { enumerable: true });
    }
  }
  if (!has(proto, Symbol.toStringTag))
    Object.defineProperty(proto, Symbol.toStringTag, { value: name, configurable: true });
  if (cls.name !== name) Object.defineProperty(cls, 'name', { value: name, configurable: true });
  if (!hidden) for (const n of [name, ...alias])
    Object.defineProperty(global, n, { value: cls, writable: true, configurable: true });
  return cls;
}
/** The same for a class whose members work on nothing else, and say so. */
function exposeStrict(name, cls) {
  const proto = cls.prototype;
  for (const k of Reflect.ownKeys(proto)) {
    const d = Object.getOwnPropertyDescriptor(proto, k);
    if (k === 'constructor' || typeof k === 'symbol') continue;
    for (const w of ['get', 'set', 'value']) {
      const f = d[w];
      // Those that give a promise say in it what is wrong.
      if (typeof f !== 'function' || f instanceof LATER) continue;
      d[w] = { f(...a) { if (this === null || typeof this !== 'object' || !Reflect.apply(isOver, proto, [this])) throw new TypeError('Illegal invocation'); return Reflect.apply(f, this, a); } }.f;
      Object.defineProperties(d[w], { name: { value: f.name, configurable: true }, length: { value: f.length, configurable: true } });
    }
    Object.defineProperty(proto, k, d);
  }
  return expose(name, cls);
}
const isOver = Object.prototype.isPrototypeOf, LATER = (async () => {}).constructor;
/** Adds members to a prototype or namespace that exists. */
/** Members that say in a promise what is wrong. */
const PROMISING = new Set(['play', 'setSinkId', 'setMediaKeys', 'requestPictureInPicture', 'exitPictureInPicture', 'requestFullscreen', 'exitFullscreen', 'exitPointerLock', 'requestPointerLock', 'hasStorageAccess', 'requestStorageAccess', 'hasUnpartitionedCookieAccess', 'decode', 'hasPrivateToken', 'hasRedemptionRecord', 'requestStorageAccessFor', 'browsingTopics']);
function extend(target, members) {
  for (const k of Reflect.ownKeys(members)) {
    const d = Object.getOwnPropertyDescriptor(members, k);
    d.enumerable = typeof k === 'string';
    // Accessors that were made for a computed name do not know it yet.
    for (const w of ['get', 'set']) if ((d[w]?.name === w || d[w]?.name === '') && typeof k === 'string') Object.defineProperty(d[w], 'name', { value: `${w} ${k}`, configurable: true });
    d.configurable = true;
    // Members of nodes and the like work with nothing else.
    for (const w of ['get', 'set', 'value']) if (typeof d[w] === 'function' && !PROMISING.has(k)) d[w] = N.guarded(target, d[w], d[w].length);
    Object.defineProperty(target, k, d);
  }
  return target;
}
function constants(cls, values) {
  for (const o of [cls, cls.prototype]) if (o) for (const k in values)
    Object.defineProperty(o, k, { value: values[k], enumerable: true, writable: false, configurable: false });
}
function secret(key) {
  if (key !== SECRET) throw new TypeError('Illegal constructor');
}
const register = N.register;
const error = (name, message) => name === 'QuotaExceededError' ? new QuotaExceededError(message) : new DOMException(message, name);
register('quotaError', (message) => new QuotaExceededError(message));
if (!N.isIsolated()) delete global.SharedArrayBuffer; // Only for pages that keep others out.
const hide = (o, k, value) => Object.defineProperty(o, k, { value, writable: true, configurable: true, enumerable: false });

/** Converts to a sequence, as Web IDL does. */
function sequence(v, what = 'value') {
  if (v === null || typeof v !== 'object' && typeof v !== 'function' || typeof v[Symbol.iterator] !== 'function')
    throw new TypeError(`The provided ${what} cannot be converted to a sequence.`);
  return [...v];
}
const usv = (v) => `${v}`.toWellFormed();
const callable = (f) => typeof f === 'function';
const call = (f, self, ...args) => {
  try { return Reflect.apply(f, self, args); } catch (e) { N.report(e); }
};
/** An object of a class that iterates over pairs. */
function pairs(cls, name, list) {
  const proto = Object.create(iteratorPrototype, { [Symbol.toStringTag]: { value: `${name} Iterator`, configurable: true } });
  const state = new WeakMap();
  extend(proto, {
    next() {
      const s = state.get(this);
      if (!s) throw new TypeError('Illegal invocation');
      const l = list(s.of);
      if (s.i >= l.length) return { value: undefined, done: true };
      const [k, v] = l[s.i++];
      return { value: s.kind === 0 ? k : s.kind === 1 ? v : [k, v], done: false };
    },
  });
  const make = (of, kind) => { const it = Object.create(proto); state.set(it, { of, kind, i: 0 }); return it; };
  extend(cls.prototype, {
    entries() { return make(this, 2); },
    keys() { return make(this, 0); },
    values() { return make(this, 1); },
    forEach(callback, self = undefined) {
      if (!callable(callback)) throw new TypeError(`Failed to execute 'forEach' on '${name}': parameter 1 is not of type 'Function'.`);
      for (let i = 0; i < list(this).length; i++) { const [k, v] = list(this)[i]; Reflect.apply(callback, self, [v, k, this]); }
    },
  });
  Object.defineProperty(cls.prototype, Symbol.iterator, { value: cls.prototype.entries, writable: true, configurable: true });
}
/** Gives a class numbered elements that come from `list(this)`. */
function indexed(cls, list, named) {
  const get = (t, k) => {
    if (typeof k !== 'string') return undefined;
    const i = Number(k);
    if (String(i >>> 0) === k) return list(t)[i];
    return named && !(k in t) ? named(t, k) : undefined;
  };
  const handler = {
    get(t, k) { const v = get(t, k); return v !== undefined ? v : Reflect.get(t, k, t); },
    has(t, k) { return get(t, k) !== undefined || Reflect.has(t, k); },
    getOwnPropertyDescriptor(t, k) {
      const v = get(t, k);
      if (v !== undefined) return { value: v, enumerable: true, configurable: true, writable: false };
      return Reflect.getOwnPropertyDescriptor(t, k);
    },
    ownKeys(t) { return [...list(t).keys()].map(String).concat(Reflect.ownKeys(t)); },
    set(t, k, v) { return Reflect.set(t, k, v); },
  };
  // Methods see the object itself, whose private state the proxy lacks.
  const real = new WeakMap();
  for (const k of Reflect.ownKeys(cls.prototype)) {
    const d = Object.getOwnPropertyDescriptor(cls.prototype, k);
    if (k === 'constructor') continue;
    for (const part of ['value', 'get', 'set']) {
      const f = d[part];
      if (!callable(f)) continue;
      const o = { [f.name]: function (...a) { if (a.length < f.length) throw new TypeError(`Failed to execute '${String(k)}' on '${cls.name}': ${f.length} argument${f.length > 1 ? 's' : ''} required, but only ${a.length} present.`); return Reflect.apply(f, real.get(this) ?? this, a); } };
      Object.defineProperty(o[f.name], 'length', { value: f.length, configurable: true });
      d[part] = o[f.name];
    }
    Object.defineProperty(cls.prototype, k, d);
  }
  Object.defineProperty(cls.prototype, Symbol.iterator, { value: Array.prototype.values, writable: true, configurable: true });
  return (o) => { const p = new Proxy(o, handler); real.set(p, o); return p; };
}

class QuotaExceededError extends DOMException {
  #quota = null; #requested = null;
  constructor(message = '', { quota, requested } = {}) {
    super(message, 'QuotaExceededError');
    const number = (v, n) => { v = Number(v); if (!isFinite(v)) throw new TypeError(`Failed to construct 'QuotaExceededError': Failed to read the '${n}' property from 'QuotaExceededErrorOptions': The provided double value is non-finite.`); if (v < 0) throw new RangeError(`Failed to construct 'QuotaExceededError': ${n} must be greater than or equal to 0.`); return v; };
    if (quota !== undefined) this.#quota = number(quota, 'quota');
    if (requested !== undefined) this.#requested = number(requested, 'requested');
    if (this.#quota !== null && this.#requested !== null && this.#requested < this.#quota) throw new RangeError("Failed to construct 'QuotaExceededError': requested must be greater than or equal to quota.");
  }
  get quota() { return this.#quota; } get requested() { return this.#requested; }
}
expose('QuotaExceededError', QuotaExceededError);

// ---- URLs ----------------------------------------------------------------

const [HREF, ORIGIN, PROTOCOL, USERNAME, PASSWORD, HOST, HOSTNAME, PORT, PATHNAME, SEARCH, HASH] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

function formDecode(s) {
  s = s.replaceAll('+', ' ');
  if (!s.includes('%')) return s;
  const bytes = new Uint8Array(N.encode(s));
  const out = [];
  const hex = (b) => b >= 48 && b <= 57 ? b - 48 : (b |= 32) >= 97 && b <= 102 ? b - 87 : -1;
  for (let i = 0; i < bytes.length; i++) {
    const h = bytes[i] === 37 ? hex(bytes[i + 1]) : -1, l = h >= 0 ? hex(bytes[i + 2]) : -1;
    if (l >= 0) { out.push(h * 16 + l); i += 2; } else out.push(bytes[i]);
  }
  return N.decode(N.newDecoder('utf-8', true), new Uint8Array(out), false, true);
}
const formEncode = (s) => encodeURIComponent(s).replace(/[!'()~]|%20/g, (c) => c === '%20' ? '+' : '%' + c.charCodeAt(0).toString(16).toUpperCase());
function parseForm(s) {
  const out = [];
  for (const part of s.split('&')) {
    if (!part) continue;
    const i = part.indexOf('=');
    out.push(i < 0 ? [formDecode(part), ''] : [formDecode(part.slice(0, i)), formDecode(part.slice(i + 1))]);
  }
  return out;
}
const serializeForm = (l) => l.map(([k, v]) => `${formEncode(k)}=${formEncode(v)}`).join('&');

let paramsList, paramsOf, setParams;
class URLSearchParams {
  #list = [];
  #url = null;
  static {
    paramsList = (p) => p.#list;
    paramsOf = (url) => { const p = new URLSearchParams(); p.#url = url; return p; };
    setParams = (p, s) => { p.#list = parseForm(s); };
  }
  constructor(init = '') {
    if (init !== null && (typeof init === 'object' || typeof init === 'function')) {
      if (init[Symbol.iterator] != null) {
        for (const p of init) {
          const pair = sequence(p, 'pair');
          if (pair.length !== 2) throw new TypeError("Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements");
          this.#list.push([usv(pair[0]), usv(pair[1])]);
        }
      } else for (const k of Reflect.ownKeys(init)) {
        const d = Object.getOwnPropertyDescriptor(init, k);
        if (d && d.enumerable) this.#list.push([usv(k), usv(init[k])]);
      }
    } else {
      init = usv(init);
      this.#list = parseForm(init[0] === '?' ? init.slice(1) : init);
    }
  }
  #update() { if (this.#url) this.#url(serializeForm(this.#list)); }
  get size() { return this.#list.length; }
  append(name, value) {
    need(arguments, 2, 'append', 'URLSearchParams');
    this.#list.push([usv(name), usv(value)]); this.#update();
  }
  delete(name, value) {
    need(arguments, 1, 'delete', 'URLSearchParams');
    name = usv(name);
    if (value !== undefined) value = usv(value);
    this.#list = this.#list.filter((p) => p[0] !== name || value !== undefined && p[1] !== value);
    this.#update();
  }
  get(name) { need(arguments, 1, 'get', 'URLSearchParams'); name = usv(name); return this.#list.find((p) => p[0] === name)?.[1] ?? null; }
  getAll(name) { need(arguments, 1, 'getAll', 'URLSearchParams'); name = usv(name); return this.#list.filter((p) => p[0] === name).map((p) => p[1]); }
  has(name, value) {
    need(arguments, 1, 'has', 'URLSearchParams');
    name = usv(name);
    if (value !== undefined) value = usv(value);
    return this.#list.some((p) => p[0] === name && (value === undefined || p[1] === value));
  }
  set(name, value) {
    need(arguments, 2, 'set', 'URLSearchParams');
    name = usv(name); value = usv(value);
    const i = this.#list.findIndex((p) => p[0] === name);
    if (i < 0) this.#list.push([name, value]);
    else {
      this.#list[i][1] = value;
      this.#list = this.#list.filter((p, k) => k <= i || p[0] !== name);
    }
    this.#update();
  }
  sort() { this.#list.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this.#update(); }
  toString() { return serializeForm(this.#list); }
}
function need(args, n, method, name) {
  if (args.length < n)
    throw new TypeError(`Failed to execute '${method}' on '${name}': ${n} argument${n > 1 ? 's' : ''} required, but only ${args.length} present.`);
}
pairs(URLSearchParams, 'URLSearchParams', (p) => paramsList(p));
expose('URLSearchParams', URLSearchParams);

class URL {
  #p;
  #params = null;
  constructor(url, base = undefined) {
    if (arguments.length < 1) throw new TypeError("Failed to construct 'URL': 1 argument required, but only 0 present.");
    this.#p = N.url(url, base);
    if (!this.#p) throw new TypeError("Failed to construct 'URL': Invalid URL");
  }
  static canParse(url, base = undefined) { return N.url(url, base) !== null; }
  static parse(url, base = undefined) { return N.url(url, base) ? new URL(url, base) : null; }
  static createObjectURL(o) {
    if (!isA(o, 'Blob')) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
    const url = `blob:${origin()}/${uuid()}`;
    N.putBlob(url, blobBytes(o), o.type);
    return url;
  }
  static revokeObjectURL(url) { N.dropBlob(`${url}`); }
  #set(part, v) {
    this.#p = N.setUrlPart(this.#p[HREF], part, v) ?? this.#p;
    if (part === 'search' && this.#params) setParams(this.#params, this.#p[SEARCH].slice(1));
  }
  get href() { return this.#p[HREF]; }
  set href(v) {
    const p = N.url(v);
    if (!p) throw new TypeError("Failed to set the 'href' property on 'URL': Invalid URL");
    this.#p = p;
    if (this.#params) setParams(this.#params, p[SEARCH].slice(1));
  }
  get origin() { return this.#p[ORIGIN]; }
  get protocol() { return this.#p[PROTOCOL]; } set protocol(v) { this.#set('protocol', v); }
  get username() { return this.#p[USERNAME]; } set username(v) { this.#set('username', v); }
  get password() { return this.#p[PASSWORD]; } set password(v) { this.#set('password', v); }
  get host() { return this.#p[HOST]; } set host(v) { this.#set('host', v); }
  get hostname() { return this.#p[HOSTNAME]; } set hostname(v) { this.#set('hostname', v); }
  get port() { return this.#p[PORT]; } set port(v) { this.#set('port', v); }
  get pathname() { return this.#p[PATHNAME]; } set pathname(v) { this.#set('pathname', v); }
  get search() { return this.#p[SEARCH]; } set search(v) { this.#set('search', v); }
  get hash() { return this.#p[HASH]; } set hash(v) { this.#set('hash', v); }
  get searchParams() {
    if (!this.#params) {
      this.#params = paramsOf((s) => { this.#p = N.setUrlPart(this.#p[HREF], 'search', s) ?? this.#p; });
      setParams(this.#params, this.#p[SEARCH].slice(1));
    }
    return this.#params;
  }
  toString() { return this.#p[HREF]; }
  toJSON() { return this.#p[HREF]; }
}
expose('URL', URL, { alias: ['webkitURL'] });

/** An address relative to the page's. */
function resolve(url, what = 'URL') {
  const p = N.url(url, N.baseUrl());
  if (!p) throw new TypeError(`Failed to parse ${what} from ${url}`);
  return p;
}
const pageParts = () => N.url(N.pageUrl());
const origin = () => N.origin();

// ---- events and signals --------------------------------------------------

let abortSignal, signalState;
class AbortSignal extends EventTarget {
  #s = { aborted: false, reason: undefined, steps: [], sources: null };
  static { signalState = (s) => s.#s; }
  constructor(key = 0) { secret(key); super(); }
  static abort(reason = error('AbortError', 'signal is aborted without reason')) {
    const s = new AbortSignal(SECRET);
    s.#s.aborted = true; s.#s.reason = reason;
    return s;
  }
  static timeout(ms) {
    need(arguments, 1, 'timeout', 'AbortSignal');
    const s = new AbortSignal(SECRET);
    setTimeout(() => abortSignal(s, error('TimeoutError', 'signal timed out')), ms);
    return s;
  }
  static any(signals) {
    const s = new AbortSignal(SECRET);
    signals = sequence(signals);
    for (const o of signals) if (o.aborted) { s.#s.aborted = true; s.#s.reason = o.reason; return s; }
    for (const o of signals) o.#s.steps.push(() => abortSignal(s, o.reason));
    return s;
  }
  get aborted() { return this.#s.aborted; }
  get reason() { return this.#s.reason; }
  throwIfAborted() { if (this.#s.aborted) throw this.#s.reason; }
}
N.handlers(AbortSignal.prototype, ['abort']);
abortSignal = (signal, reason = error('AbortError', 'signal is aborted without reason')) => {
  const s = signalState(signal);
  if (s.aborted) return;
  s.aborted = true; s.reason = reason;
  const steps = s.steps; s.steps = [];
  for (const f of steps) call(f);
  N.fire(signal, 'abort');
};
register('onAbort', (signal, f) => { signalState(signal).steps.push(f); });
expose('AbortSignal', AbortSignal);
let setSignal;
class AbortController {
  #signal = new AbortSignal(SECRET);
  static { setSignal = (c, s) => { c.#signal = s; }; }
  get signal() { return this.#signal; }
  abort(reason = undefined) { abortSignal(this.#signal, reason); }
}
expose('AbortController', AbortController);

// ---- text and binary data ------------------------------------------------

const viewBytes = (v) => {
  if (N.kind(v) === 'buffer' || v instanceof ArrayBuffer) return new Uint8Array(v);
  if (ArrayBuffer.isView(v)) return v.buffer.detached ? new Uint8Array(0) : new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  throw new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
};
/** Does something with the storage of a bucket; 0 is the usual one. */
const inBucket = (bucket, f) => { if (!bucket) return f(); N.useBucket(bucket); try { return f(); } finally { N.useBucket(0); } };
let newFactory, newCaches;
const encodeText = (s) => new Uint8Array(N.encode(usv(s)));

class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(input = '') { return encodeText(input); }
  encodeInto(source, destination) {
    source = usv(source);
    let read = 0, written = 0;
    for (const c of source) {
      const b = encodeText(c);
      if (written + b.length > destination.length) break;
      destination.set(b, written);
      written += b.length; read += c.length;
    }
    return { read, written };
  }
}
expose('TextEncoder', TextEncoder);
class TextDecoder {
  #label; #name; #fatal; #bom; #decoder = null;
  constructor(label = 'utf-8', options = {}) {
    this.#name = N.encodingName(label);
    if (this.#name === null) throw new RangeError(`Failed to construct 'TextDecoder': The encoding label provided ('${label}') is invalid.`);
    this.#label = label;
    this.#fatal = !!options?.fatal; this.#bom = !!options?.ignoreBOM;
  }
  get encoding() { return this.#name; }
  get fatal() { return this.#fatal; }
  get ignoreBOM() { return this.#bom; }
  decode(input = undefined, options = {}) {
    this.#decoder ??= N.newDecoder(this.#label, this.#bom);
    const stream = !!options?.stream;
    const s = N.decode(this.#decoder, input === undefined ? undefined : viewBytes(input), this.#fatal, !stream);
    if (!stream || s === null) this.#decoder = null;
    if (s === null) throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.");
    return s;
  }
}
expose('TextDecoder', TextDecoder);
const decodeUtf8 = (bytes) => N.decode(N.newDecoder('utf-8', false), bytes, false, true);

let blobBytes;
class Blob {
  #bytes; #type;
  static { blobBytes = HOME.blobBytes = (b) => #bytes in b ? b.#bytes : homeOf(b).blobBytes(b); }
  constructor(parts = [], options = {}) {
    if (parts === SECRET) { this.#bytes = options.bytes; this.#type = options.type; return; }
    const all = [];
    for (const p of sequence(parts, 'blobParts')) {
      if (isA(p, 'Blob')) all.push(blobBytes(p));
      else if (p instanceof ArrayBuffer || ArrayBuffer.isView(p)) all.push(viewBytes(p).slice());
      else all.push(encodeText(options?.endings === 'native' ? `${p}`.replace(/\r\n?|\n/g, '\r\n') : p));
    }
    this.#bytes = join(all);
    const type = `${options?.type ?? ''}`;
    this.#type = /^[\x20-\x7e]*$/.test(type) ? type.toLowerCase() : '';
  }
  get size() { return this.#bytes.length; }
  get type() { return this.#type; }
  slice(start = 0, end = this.size, type = '') {
    return new Blob(SECRET, { bytes: this.#bytes.slice(start, end), type: /^[\x20-\x7e]*$/.test(type = `${type}`) ? type.toLowerCase() : '' });
  }
  async text() { return decodeUtf8(this.#bytes); }
  async arrayBuffer() { return this.#bytes.slice().buffer; }
  async bytes() { return this.#bytes.slice(); }
  stream() { return bytesStream(this.#bytes); }
}
function join(all) {
  let n = 0;
  for (const a of all) n += a.length;
  const out = new Uint8Array(n);
  n = 0;
  for (const a of all) { out.set(a, n); n += a.length; }
  return out;
}
expose('Blob', Blob);
let fileAt;
class File extends Blob {
  #name; #modified; #where = '';
  /** Says where a file is under the directory that was picked. */
  static { fileAt = (f, where) => { f.#where = where; return f; }; }
  constructor(parts, name, options = {}) {
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'File': 2 arguments required, but only ${arguments.length} present.`);
    super(parts, options);
    this.#name = usv(name); this.#modified = Number(options?.lastModified ?? Date.now());
  }
  get name() { return this.#name; }
  get lastModified() { return this.#modified; }
  get lastModifiedDate() { return new Date(this.#modified); }
  get webkitRelativePath() { return this.#where; }
}
expose('File', File);
const filesOf = new WeakMap();
class FileList {
  constructor(key = 0, files) { secret(key); filesOf.set(this, files); }
  get length() { return filesOf.get(this).length; }
  item(i) { return filesOf.get(this)[i >>> 0] ?? null; }
}
const wrapFiles = indexed(FileList, (l) => filesOf.get(l));
const newFileList = (files) => wrapFiles(new FileList(SECRET, files));
expose('FileList', FileList);
hide(FileList.prototype, Symbol.iterator, Array.prototype.values);

class FileReader extends EventTarget {
  #state = 0; #result = null; #error = null; #job = 0;
  get readyState() { return this.#state; }
  get result() { return this.#result; }
  get error() { return this.#error; }
  #read(blob, how) {
    if (!isA(blob, 'Blob')) throw new TypeError(`Failed to read: parameter 1 is not of type 'Blob'.`);
    if (this.#state === 1) throw error('InvalidStateError', 'The object is already busy reading Blobs.');
    this.#state = 1; this.#result = null; this.#error = null;
    const job = ++this.#job, bytes = blobBytes(blob);
    const send = (kind) => N.fire(this, new ProgressEvent(kind, { lengthComputable: true, loaded: kind === 'loadstart' ? 0 : bytes.length, total: bytes.length }));
    setTimeout(() => {
      if (job !== this.#job) return;
      send('loadstart');
      if (job !== this.#job) return;
      this.#result = how(bytes, blob);
      this.#state = 2;
      send('progress'); send('load');
      if (this.#state !== 1) send('loadend');
    });
  }
  readAsText(blob, encoding = 'utf-8') { this.#read(blob, (b) => N.decode(N.newDecoder(encoding, false), b, false, true)); }
  readAsArrayBuffer(blob) { this.#read(blob, (b) => b.slice().buffer); }
  readAsDataURL(blob) { this.#read(blob, (b, o) => `data:${o.type || 'application/octet-stream'};base64,${N.base64(b)}`); }
  readAsBinaryString(blob) { this.#read(blob, (b) => N.latin1(b)); }
  abort() {
    if (this.#state !== 1) return;
    this.#job++; this.#state = 2; this.#result = null;
    this.#error = error('AbortError', 'The operation was aborted.');
    N.fire(this, new ProgressEvent('abort')); N.fire(this, new ProgressEvent('loadend'));
  }
}
constants(FileReader, { EMPTY: 0, LOADING: 1, DONE: 2 });
N.handlers(FileReader.prototype, ['loadstart', 'progress', 'load', 'abort', 'error', 'loadend']);
expose('FileReader', FileReader);

extend(global, {
  btoa(s) {
    need(arguments, 1, 'btoa', 'Window');
    const r = N.btoa(`${s}`);
    if (r === null) throw error('InvalidCharacterError', "Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.");
    return r;
  },
  atob(s) {
    need(arguments, 1, 'atob', 'Window');
    const r = N.atob(`${s}`);
    if (r === null) throw error('InvalidCharacterError', "Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.");
    return r;
  },
});

// ---- random names --------------------------------------------------------

const hex = (b) => b.toString(16).padStart(2, '0');
function uuid() {
  const b = new Uint8Array(16);
  N.random(b);
  b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128;
  const s = Array.from(b, hex).join('');
  return `${s.slice(0, 8)}-${s.slice(8, 12)}-${s.slice(12, 16)}-${s.slice(16, 20)}-${s.slice(20)}`;
}
