// ---- streams -------------------------------------------------------------

let readable, newReadable;
const waiter = () => { const w = Promise.withResolvers(); w.promise.catch(() => {}); return w; };
class ReadableStreamDefaultController {
  #s;
  constructor(key, s) { secret(key); this.#s = s; }
  get desiredSize() { return readable(this.#s).room(); }
  enqueue(chunk) {
    const s = readable(this.#s);
    if (s.state !== 'readable' || s.closing) throw new TypeError("Failed to execute 'enqueue' on 'ReadableStreamDefaultController': Cannot enqueue a chunk into a closed readable stream");
    s.push(chunk);
  }
  close() {
    const s = readable(this.#s);
    if (s.state !== 'readable' || s.closing) throw new TypeError("Failed to execute 'close' on 'ReadableStreamDefaultController': Cannot close a closed readable stream");
    s.closing = true;
    if (!s.queue.length) s.close();
  }
  error(e = undefined) { readable(this.#s).fail(e); }
}
expose('ReadableStreamDefaultController', ReadableStreamDefaultController);
class ReadableByteStreamController {
  #s;
  constructor(key, s) { secret(key); this.#s = s; }
  get byobRequest() { return null; }
  get desiredSize() { return readable(this.#s).room(); }
  enqueue(chunk) { const s = readable(this.#s); if (s.state !== 'readable' || s.closing) throw new TypeError('The stream is closed'); s.push(viewBytes(chunk)); }
  close() { const s = readable(this.#s); if (s.closing) throw new TypeError('The stream is closed'); s.closing = true; if (!s.queue.length) s.close(); }
  error(e = undefined) { readable(this.#s).fail(e); }
}
expose('ReadableByteStreamController', ReadableByteStreamController);

/** The state that a ReadableStream shares with its reader and controller. */
class Readable {
  state = 'readable'; queue = []; size = 0; reads = []; reader = null; closed = waiter(); error = undefined;
  closing = false; pulling = false; again = false; started = false; disturbed = false;
  constructor(stream, source, strategy) {
    this.source = source ?? {};
    this.bytes = this.source.type === 'bytes';
    this.mark = Number(strategy?.highWaterMark ?? (this.bytes ? 0 : 1));
    if (!(this.mark >= 0)) throw new RangeError('Invalid highWaterMark');
    this.measure = strategy?.size ? (c) => Reflect.apply(strategy.size, undefined, [c]) : () => 1;
    this.stream = stream;
  }
  start() {
    this.controller = this.bytes ? new ReadableByteStreamController(SECRET, this.stream) : new ReadableStreamDefaultController(SECRET, this.stream);
    const r = this.source.start?.(this.controller);
    Promise.resolve(r).then(() => { this.started = true; this.pull(); }, (e) => this.fail(e));
  }
  room() { return this.state === 'errored' ? null : this.state === 'closed' ? 0 : this.mark - this.size; }
  push(chunk) {
    if (this.reads.length) this.reads.shift().resolve({ value: chunk, done: false });
    else {
      let n;
      try { n = this.bytes ? chunk.length : Number(this.measure(chunk)); if (!(n >= 0) || n === Infinity) throw new RangeError('Invalid chunk size'); } catch (e) { this.fail(e); throw e; }
      this.queue.push([chunk, n]); this.size += n;
    }
    this.pull();
  }
  pull() {
    if (!this.started || this.state !== 'readable' || this.closing || !this.source.pull) return;
    if (!this.reads.length && this.room() <= 0) return;
    if (this.pulling) { this.again = true; return; }
    this.pulling = true;
    let r;
    try { r = this.source.pull(this.controller); } catch (e) { this.fail(e); return; }
    Promise.resolve(r).then(() => { this.pulling = false; if (this.again) { this.again = false; this.pull(); } }, (e) => this.fail(e));
  }
  read() {
    this.disturbed = true;
    if (this.queue.length) {
      const [chunk, n] = this.queue.shift();
      this.size -= n;
      if (this.closing && !this.queue.length) this.close(); else this.pull();
      return Promise.resolve({ value: chunk, done: false });
    }
    if (this.state === 'closed') return Promise.resolve({ value: undefined, done: true });
    if (this.state === 'errored') return Promise.reject(this.error);
    const w = Promise.withResolvers();
    this.reads.push(w);
    this.pull();
    return w.promise;
  }
  close() {
    if (this.state !== 'readable') return;
    this.state = 'closed';
    for (const r of this.reads.splice(0)) r.resolve({ value: undefined, done: true });
    this.closed.resolve();
  }
  fail(e) {
    if (this.state !== 'readable') return;
    this.state = 'errored'; this.error = e; this.queue = []; this.size = 0;
    for (const r of this.reads.splice(0)) r.reject(e);
    this.closed.reject(e);
  }
  async cancel(reason) {
    this.disturbed = true;
    if (this.state === 'closed') return;
    if (this.state === 'errored') throw this.error;
    this.queue = []; this.size = 0;
    this.close();
    await this.source.cancel?.(reason);
  }
}
class ReadableStream {
  #s;
  static { readable = (s) => s.#s; newReadable = (source, strategy) => new ReadableStream(source, strategy); }
  constructor(source = {}, strategy = {}) {
    if (source === null) throw new TypeError("Failed to construct 'ReadableStream': parameter 1 is not an object");
    this.#s = new Readable(this, source, strategy);
    this.#s.start();
  }
  static from(iterable) {
    const it = iterable[Symbol.asyncIterator] ? iterable[Symbol.asyncIterator]() : iterable[Symbol.iterator]();
    return new ReadableStream({
      async pull(c) { const { value, done } = await it.next(); if (done) c.close(); else c.enqueue(await value); },
      async cancel(r) { await it.return?.(r); },
    }, { highWaterMark: 0 });
  }
  get locked() { return this.#s.reader !== null; }
  async cancel(reason) {
    if (this.locked) throw new TypeError("Failed to execute 'cancel' on 'ReadableStream': Cannot cancel a locked stream");
    return this.#s.cancel(reason);
  }
  getReader(options = undefined) {
    return options?.mode === 'byob' ? new ReadableStreamBYOBReader(this) : new ReadableStreamDefaultReader(this);
  }
  tee() {
    const reader = this.getReader(), out = [], cancelled = [false, false];
    let reading = false;
    const pull = async () => {
      if (reading) return;
      reading = true;
      try {
        const { value, done } = await reader.read();
        reading = false;
        out.forEach((s, i) => { const c = readable(s).controller; if (cancelled[i]) return; if (done) c.close(); else c.enqueue(value); });
      } catch (e) { out.forEach((s) => readable(s).fail(e)); }
    };
    for (const i of [0, 1]) out.push(new ReadableStream({
      pull,
      cancel(r) { cancelled[i] = true; if (cancelled[0] && cancelled[1]) return reader.cancel(r); },
    }));
    return out;
  }
  async pipeTo(destination, { preventClose = false, preventAbort = false, preventCancel = false, signal } = {}) {
    if (!(destination instanceof WritableStream)) throw new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': parameter 1 is not of type 'WritableStream'.");
    if (this.locked || destination.locked) throw new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe a locked stream");
    const reader = this.getReader(), writer = destination.getWriter();
    const stopped = signal ? new Promise((_, no) => { if (signal.aborted) no(signal.reason); else signalState(signal).steps.push(() => no(signal.reason)); }) : null;
    try {
      for (;;) {
        await writer.ready;
        let read;
        try { read = await (stopped ? Promise.race([stopped, reader.read()]) : reader.read()); } catch (e) {
          if (!preventAbort) await writer.abort(e).catch(() => {});
          throw e;
        }
        if (read.done) break;
        writer.write(read.value).catch(() => {});
      }
      if (!preventClose) await writer.close();
    } catch (e) {
      if (!preventCancel) await reader.cancel(e).catch(() => {});
      throw e;
    } finally { reader.releaseLock(); writer.releaseLock(); }
  }
  pipeThrough(transform, options = {}) {
    const p = this.pipeTo(transform.writable, options);
    p.catch(() => {});
    return transform.readable;
  }
  values({ preventCancel = false } = {}) {
    const reader = this.getReader();
    return {
      __proto__: asyncIteratorPrototype,
      async next() { const r = await reader.read(); if (r.done) reader.releaseLock(); return r; },
      async return(v) { if (!preventCancel) await reader.cancel(v); reader.releaseLock(); return { value: v, done: true }; },
    };
  }
}
const asyncIteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype));
hide(ReadableStream.prototype, Symbol.asyncIterator, ReadableStream.prototype.values);
expose('ReadableStream', ReadableStream);
class ReadableStreamDefaultReader {
  #s;
  constructor(stream) {
    if (!(stream instanceof ReadableStream)) throw new TypeError("parameter 1 is not of type 'ReadableStream'.");
    if (stream.locked) throw new TypeError("Failed to construct 'ReadableStreamDefaultReader': ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader");
    this.#s = readable(stream);
    this.#s.reader = this;
  }
  get closed() { return this.#s ? this.#s.closed.promise : Promise.reject(new TypeError('The reader was released')); }
  read() { return this.#s ? this.#s.read() : Promise.reject(new TypeError('The reader was released')); }
  cancel(reason) { return this.#s ? this.#s.cancel(reason) : Promise.reject(new TypeError('The reader was released')); }
  releaseLock() {
    if (!this.#s) return;
    for (const r of this.#s.reads.splice(0)) r.reject(new TypeError('The reader was released'));
    this.#s.reader = null; this.#s = null;
  }
}
expose('ReadableStreamDefaultReader', ReadableStreamDefaultReader);
class ReadableStreamBYOBReader extends ReadableStreamDefaultReader {
  #rest = null;
  async read(view) {
    if (!ArrayBuffer.isView(view)) throw new TypeError("parameter 1 is not of type 'ArrayBufferView'.");
    let chunk = this.#rest;
    if (!chunk) { const r = await super.read(); if (r.done) return { value: new view.constructor(view.buffer, view.byteOffset, 0), done: true }; chunk = r.value; }
    const into = viewBytes(view), n = Math.min(into.length, chunk.length);
    into.set(chunk.subarray(0, n));
    this.#rest = n < chunk.length ? chunk.subarray(n) : null;
    return { value: new view.constructor(view.buffer, view.byteOffset, n / (view.BYTES_PER_ELEMENT ?? 1)), done: false };
  }
}
expose('ReadableStreamBYOBReader', ReadableStreamBYOBReader);
const bytesStream = (bytes) => newReadable({
  type: 'bytes',
  start(c) { if (bytes.length) c.enqueue(bytes.slice()); c.close(); },
});

let writable;
class Writable {
  state = 'writable'; error = undefined; writer = null; queue = []; size = 0; busy = true; closed = waiter(); ready = waiter(); controller; closing = null;
  constructor(sink, strategy) {
    this.sink = sink ?? {};
    this.mark = Number(strategy?.highWaterMark ?? 1);
    this.measure = strategy?.size ? (c) => Reflect.apply(strategy.size, undefined, [c]) : () => 1;
    this.abort = new AbortController();
    this.controller = new WritableStreamDefaultController(SECRET, this);
  }
  start() {
    this.update();
    Promise.resolve(this.sink.start?.(this.controller)).then(() => { this.busy = false; this.run(); }, (e) => this.fail(e));
  }
  update() {
    const open = this.state !== 'writable' || this.size < this.mark;
    if (open) this.ready.resolve();
    else if (this.isReady) this.ready = waiter();
    this.isReady = open;
  }
  isReady = true;
  write(chunk) {
    if (this.state === 'errored') return Promise.reject(this.error);
    if (this.state === 'closed' || this.closing) return Promise.reject(new TypeError('Cannot write to a closing writable stream'));
    const w = Promise.withResolvers();
    let n = 1;
    try { n = this.measure(chunk); } catch (e) { this.fail(e); return Promise.reject(e); }
    this.queue.push({ chunk, n, w }); this.size += n;
    this.update(); this.run();
    return w.promise;
  }
  close() {
    if (this.state !== 'writable' || this.closing) return Promise.reject(this.state === 'errored' ? this.error : new TypeError('Cannot close a closed or closing writable stream'));
    this.closing = Promise.withResolvers();
    this.run();
    return this.closing.promise;
  }
  run() {
    if (this.busy || this.state !== 'writable') return;
    const next = this.queue[0];
    if (next) {
      this.busy = true;
      Promise.resolve().then(() => this.sink.write?.(next.chunk, this.controller)).then(() => {
        this.queue.shift(); this.size -= next.n; this.busy = false;
        next.w.resolve(); this.update(); this.run();
      }, (e) => { this.busy = false; this.fail(e); });
    } else if (this.closing) {
      this.busy = true;
      Promise.resolve().then(() => this.sink.close?.()).then(() => { this.state = 'closed'; this.closing.resolve(); this.closed.resolve(); }, (e) => this.fail(e));
    }
  }
  fail(e) {
    if (this.state !== 'writable') return;
    this.state = 'errored'; this.error = e;
    for (const q of this.queue.splice(0)) q.w.reject(e);
    this.closing?.reject(e); this.closed.reject(e);
    if (!this.isReady) this.ready.reject(e); else { this.ready = waiter(); this.ready.reject(e); }
  }
  async stop(reason) {
    if (this.state !== 'writable') return;
    this.abort.abort(reason);
    this.fail(reason);
    await this.sink.abort?.(reason);
  }
}
class WritableStreamDefaultController {
  #s;
  constructor(key, s) { secret(key); this.#s = s; }
  get signal() { return this.#s.abort.signal; }
  error(e = undefined) { this.#s.fail(e); }
}
expose('WritableStreamDefaultController', WritableStreamDefaultController);
class WritableStream {
  #s;
  static { writable = (s) => s.#s; }
  constructor(sink = {}, strategy = {}) { this.#s = new Writable(sink, strategy); this.#s.start(); }
  get locked() { return this.#s.writer !== null; }
  async abort(reason) { if (this.locked) throw new TypeError('Cannot abort a locked stream'); return this.#s.stop(reason); }
  async close() { if (this.locked) throw new TypeError('Cannot close a locked stream'); return this.#s.close(); }
  getWriter() { return new WritableStreamDefaultWriter(this); }
}
expose('WritableStream', WritableStream);
class WritableStreamDefaultWriter {
  #s;
  constructor(stream) {
    if (stream.locked) throw new TypeError("Failed to construct 'WritableStreamDefaultWriter': Cannot create writer when WritableStream is locked");
    this.#s = writable(stream); this.#s.writer = this;
  }
  get closed() { return this.#s.closed.promise; }
  get ready() { return this.#s.ready.promise; }
  get desiredSize() { return this.#s.state === 'errored' ? null : this.#s.state === 'closed' ? 0 : this.#s.mark - this.#s.size; }
  write(chunk) { return this.#s ? this.#s.write(chunk) : Promise.reject(new TypeError('The writer was released')); }
  close() { return this.#s ? this.#s.close() : Promise.reject(new TypeError('The writer was released')); }
  abort(reason) { return this.#s ? this.#s.stop(reason) : Promise.reject(new TypeError('The writer was released')); }
  releaseLock() { if (this.#s) { this.#s.writer = null; this.#s = null; } }
}
expose('WritableStreamDefaultWriter', WritableStreamDefaultWriter);
class TransformStreamDefaultController {
  #r; #w;
  constructor(key, r, w) { secret(key); this.#r = r; this.#w = w; }
  get desiredSize() { return this.#r().room(); }
  enqueue(chunk) { this.#r().controller.enqueue(chunk); }
  error(e) { this.#r().fail(e); this.#w().fail(e); }
  terminate() { const r = this.#r(); if (!r.closing) r.controller.close(); this.#w().fail(new TypeError('The transform stream has been terminated')); }
}
expose('TransformStreamDefaultController', TransformStreamDefaultController);
class TransformStream {
  #readable; #writable;
  constructor(transformer = {}, writableStrategy = {}, readableStrategy = { highWaterMark: 0 }) {
    transformer ??= {};
    let wake = null;
    const c = new TransformStreamDefaultController(SECRET, () => readable(this.#readable), () => writable(this.#writable));
    const started = waiter();
    this.#readable = new ReadableStream({
      start() { return started.promise; },
      pull() { wake?.(); wake = null; },
      cancel: (r) => { writable(this.#writable).fail(r); return transformer.cancel?.(r); },
    }, readableStrategy);
    this.#writable = new WritableStream({
      start() { return started.promise; },
      write: async (chunk) => {
        const r = readable(this.#readable);
        if (r.room() <= 0 && !r.reads.length) await new Promise((yes) => { wake = yes; });
        try { if (transformer.transform) await transformer.transform(chunk, c); else c.enqueue(chunk); } catch (e) { r.fail(e); throw e; }
      },
      close: async () => {
        const r = readable(this.#readable);
        try { await transformer.flush?.(c); } catch (e) { r.fail(e); throw e; }
        if (!r.closing && r.state === 'readable') r.controller.close();
      },
      abort: (e) => { readable(this.#readable).fail(e); return transformer.cancel?.(e); },
    }, writableStrategy);
    started.resolve(transformer.start?.(c));
  }
  get readable() { return this.#readable; }
  get writable() { return this.#writable; }
}
expose('TransformStream', TransformStream);
class CountQueuingStrategy { #n; constructor({ highWaterMark }) { this.#n = Number(highWaterMark); } get highWaterMark() { return this.#n; } get size() { return () => 1; } }
expose('CountQueuingStrategy', CountQueuingStrategy);
class ByteLengthQueuingStrategy { #n; constructor({ highWaterMark }) { this.#n = Number(highWaterMark); } get highWaterMark() { return this.#n; } get size() { return (c) => c.byteLength; } }
expose('ByteLengthQueuingStrategy', ByteLengthQueuingStrategy);
class TextEncoderStream {
  #t = new TransformStream({ transform(s, c) { s = `${s}`; if (s) c.enqueue(encodeText(s)); } });
  get encoding() { return 'utf-8'; } get readable() { return this.#t.readable; } get writable() { return this.#t.writable; }
}
expose('TextEncoderStream', TextEncoderStream);
class TextDecoderStream {
  #d; #t;
  constructor(label = 'utf-8', options = {}) {
    const d = this.#d = new TextDecoder(label, options);
    this.#t = new TransformStream({
      transform(b, c) { const s = d.decode(b, { stream: true }); if (s) c.enqueue(s); },
      flush(c) { const s = d.decode(); if (s) c.enqueue(s); },
    });
  }
  get encoding() { return this.#d.encoding; } get fatal() { return this.#d.fatal; } get ignoreBOM() { return this.#d.ignoreBOM; }
  get readable() { return this.#t.readable; } get writable() { return this.#t.writable; }
}
expose('TextDecoderStream', TextDecoderStream);

// ---- fetching ------------------------------------------------------------

const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const FORBIDDEN = new Set(['accept-charset', 'accept-encoding', 'access-control-request-headers', 'access-control-request-method', 'connection', 'content-length', 'cookie', 'cookie2', 'date', 'dnt', 'expect', 'host', 'keep-alive', 'origin', 'referer', 'set-cookie', 'te', 'trailer', 'transfer-encoding', 'upgrade', 'via']);
const isForbidden = (n) => FORBIDDEN.has(n) || n.startsWith('sec-') || n.startsWith('proxy-');
let headerList, newHeaders;
class Headers {
  #list = []; #guard = 'none';
  static {
    headerList = (h) => h.#list;
    newHeaders = (list, guard) => { const h = new Headers(); h.#list = list; h.#guard = guard; return h; };
  }
  constructor(init = undefined) { if (init !== undefined) this.#fill(init); }
  #fill(init) {
    if (init === null || typeof init !== 'object') throw new TypeError("Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.");
    if (init[Symbol.iterator]) for (const p of init) {
      const l = sequence(p);
      if (l.length !== 2) throw new TypeError("Failed to construct 'Headers': Invalid value");
      this.append(l[0], l[1]);
    } else for (const k of Reflect.ownKeys(init)) if (Object.getOwnPropertyDescriptor(init, k)?.enumerable) this.append(k, init[k]);
  }
  #name(n) {
    n = `${n}`;
    if (!TOKEN.test(n)) throw new TypeError(`Failed to execute on 'Headers': Invalid name`);
    if (this.#guard === 'immutable') throw new TypeError('Headers are immutable');
    return n.toLowerCase();
  }
  #value(v) {
    v = `${v}`.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (/[\0\r\n]|[^\0-\xff]/.test(v)) throw new TypeError(`Failed to execute on 'Headers': Invalid value`);
    return v;
  }
  append(name, value) { need(arguments, 2, 'append', 'Headers'); const n = this.#name(name), v = this.#value(value); if (this.#guard === 'request' && isForbidden(n)) return; this.#list.push([n, v]); }
  delete(name) { const n = this.#name(name); this.#list = this.#list.filter((h) => h[0] !== n); }
  get(name) {
    if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'get' on 'Headers': Invalid name");
    const n = `${name}`.toLowerCase(), l = this.#list.filter((h) => h[0] === n);
    return l.length ? l.map((h) => h[1]).join(', ') : null;
  }
  getSetCookie() { return this.#list.filter((h) => h[0] === 'set-cookie').map((h) => h[1]); }
  has(name) { if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'has' on 'Headers': Invalid name"); const n = `${name}`.toLowerCase(); return this.#list.some((h) => h[0] === n); }
  set(name, value) {
    need(arguments, 2, 'set', 'Headers');
    const n = this.#name(name), v = this.#value(value);
    if (this.#guard === 'request' && isForbidden(n)) return;
    const i = this.#list.findIndex((h) => h[0] === n);
    if (i < 0) this.#list.push([n, v]);
    else { this.#list[i] = [n, v]; this.#list = this.#list.filter((h, k) => k <= i || h[0] !== n); }
  }
}
pairs(Headers, 'Headers', (h) => {
  const names = [...new Set(headerList(h).map((x) => x[0]))].sort();
  return names.flatMap((n) => n === 'set-cookie' ? h.getSetCookie().map((v) => [n, v]) : [[n, h.get(n)]]);
});
expose('Headers', Headers);

let formData;
class FormData {
  #list = [];
  static { formData = (f) => f.#list; }
  constructor(form = undefined, submitter = null) {
    if (form === undefined) return;
    if (!(form instanceof global.HTMLFormElement)) throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
    this.#list = formEntries(form, submitter);
    const e = new global.FormDataEvent('formdata', { bubbles: true, formData: this });
    N.fire(form, e);
  }
  #entry(name, value, filename) {
    if (value instanceof Blob) {
      if (!(value instanceof File) || filename !== undefined) value = new File([value], filename ?? value.name ?? 'blob', { type: value.type });
    } else value = usv(value);
    return [usv(name), value];
  }
  append(name, value, filename = undefined) { need(arguments, 2, 'append', 'FormData'); this.#list.push(this.#entry(name, value, filename)); }
  delete(name) { name = usv(name); this.#list = this.#list.filter((e) => e[0] !== name); }
  get(name) { name = usv(name); return this.#list.find((e) => e[0] === name)?.[1] ?? null; }
  getAll(name) { name = usv(name); return this.#list.filter((e) => e[0] === name).map((e) => e[1]); }
  has(name) { name = usv(name); return this.#list.some((e) => e[0] === name); }
  set(name, value, filename = undefined) {
    need(arguments, 2, 'set', 'FormData');
    const e = this.#entry(name, value, filename), i = this.#list.findIndex((x) => x[0] === e[0]);
    if (i < 0) this.#list.push(e);
    else { this.#list[i] = e; this.#list = this.#list.filter((x, k) => k <= i || x[0] !== e[0]); }
  }
}
pairs(FormData, 'FormData', (f) => formData(f));
expose('FormData', FormData);
function formEntries(form, submitter) {
  const out = [];
  for (const e of [...form.elements, ...(submitter ? [submitter] : [])]) {
    if (!e.name || N.isDisabled(e) || e.closest('datalist')) continue;
    const kind = e.localName, type = e.type;
    if (kind === 'button' || kind === 'input' && /^(submit|reset|button|image)$/.test(type)) { if (e === submitter && type !== 'image' && !out.some((o) => o[2] === e)) out.push([e.name, e.value, e]); continue; }
    if (kind === 'fieldset' || kind === 'output' || kind === 'object') continue;
    if (kind === 'select') { for (const o of e.options) if (o.selected && !o.disabled) out.push([e.name, o.value]); continue; }
    if (type === 'checkbox' || type === 'radio') { if (e.checked) out.push([e.name, e.value]); continue; }
    if (type === 'file') { out.push([e.name, new File([], '', { type: 'application/octet-stream' })]); continue; }
    out.push([e.name, kind === 'textarea' ? e.value.replace(/\r?\n/g, '\r\n') : e.value]);
  }
  return out.map((e) => [e[0], e[1]]);
}

/** Bytes, type and source of a request or response body. */
function toBody(v) {
  if (v === null || v === undefined) return { bytes: null, type: null };
  if (v instanceof ReadableStream) return { stream: v, type: null };
  if (v instanceof Blob) return { bytes: blobBytes(v), type: v.type || null };
  if (v instanceof ArrayBuffer || ArrayBuffer.isView(v)) return { bytes: viewBytes(v).slice(), type: null };
  if (v instanceof URLSearchParams) return { bytes: encodeText(v), type: 'application/x-www-form-urlencoded;charset=UTF-8' };
  if (v instanceof FormData) {
    const boundary = `----RustiumFormBoundary${uuid().replaceAll('-', '').slice(0, 16)}`;
    const esc = (s) => s.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
    const parts = [];
    for (const [k, x] of formData(v)) {
      let head = `--${boundary}\r\nContent-Disposition: form-data; name="${esc(k.replace(/\r?\n|\r/g, '\r\n'))}"`;
      if (x instanceof Blob) parts.push(encodeText(`${head}; filename="${esc(x.name)}"\r\nContent-Type: ${x.type || 'application/octet-stream'}\r\n\r\n`), blobBytes(x), encodeText('\r\n'));
      else parts.push(encodeText(`${head}\r\n\r\n${x.replace(/\r?\n|\r/g, '\r\n')}\r\n`));
    }
    parts.push(encodeText(`--${boundary}--\r\n`));
    return { bytes: join(parts), type: `multipart/form-data; boundary=${boundary}` };
  }
  return { bytes: encodeText(`${v}`), type: 'text/plain;charset=UTF-8' };
}
function parseMultipart(bytes, boundary) {
  const text = N.latin1(bytes), out = new FormData();
  for (const part of text.split(`--${boundary}`).slice(1, -1)) {
    const i = part.indexOf('\r\n\r\n');
    const head = part.slice(0, i), body = part.slice(i + 4, -2);
    const get = (k) => { const m = new RegExp(`; ${k}="([^"]*)"`).exec(head); return m ? decodeUtf8(raw(m[1])) : undefined; };
    const name = get('name'), filename = get('filename');
    if (name === undefined) throw new TypeError('Failed to fetch');
    if (filename === undefined) out.append(name, decodeUtf8(raw(body)));
    else out.append(name, new File([raw(body)], filename, { type: /content-type: *(.*)/i.exec(head)?.[1] ?? 'text/plain' }));
  }
  return out;
}
const raw = (s) => Uint8Array.from(s, (c) => c.charCodeAt(0));

/** Members of Request and Response that read the body. */
const bodies = new WeakMap();
async function consume(o, name) {
  const b = bodies.get(o);
  if (!b) throw new TypeError('Illegal invocation');
  if (o.bodyUsed || b.streamed?.locked) throw new TypeError(`Failed to execute '${name}' on '${o[Symbol.toStringTag]}': body stream already read`);
  b.used = true;
  if (b.streamed) {
    const reader = b.streamed.getReader(), all = [];
    for (;;) { const { value, done } = await reader.read(); if (done) break; all.push(viewBytes(value)); }
    return join(all);
  }
  if (b.stream) { b.streamed = b.stream; b.used = false; return consume(o, name); }
  return b.bytes ?? new Uint8Array(0);
}
const bodyMembers = {
  get body() {
    const b = bodies.get(this);
    if (b.bytes === null) return null;
    return b.streamed ??= b.stream ?? (b.used ? (() => { const s = bytesStream(new Uint8Array(0)); readable(s).disturbed = true; return s; })() : bytesStream(b.bytes));
  },
  get bodyUsed() { const b = bodies.get(this); return !!b.used || !!b.streamed && readable(b.streamed).disturbed; },
  async arrayBuffer() { const b = await consume(this, 'arrayBuffer'); return b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer; },
  async bytes() { return (await consume(this, 'bytes')).slice(); },
  async blob() { return new Blob(SECRET, { bytes: await consume(this, 'blob'), type: (this.headers.get('content-type') ?? '').toLowerCase() }); },
  async text() { return decodeUtf8(await consume(this, 'text')); },
  async json() { return JSON.parse(decodeUtf8(await consume(this, 'json'))); },
  async formData() {
    const type = this.headers.get('content-type') ?? '', b = await consume(this, 'formData');
    const m = /^multipart\/form-data;.*boundary="?([^";]+)/i.exec(type);
    if (m) return parseMultipart(b, m[1]);
    if (/^application\/x-www-form-urlencoded/i.test(type)) { const f = new FormData(); for (const [k, v] of parseForm(decodeUtf8(b))) f.append(k, v); return f; }
    throw new TypeError("Failed to execute 'formData': Failed to fetch");
  },
};

let requestState;
class Request {
  #r;
  static { requestState = (r) => r.#r; }
  constructor(input, init = {}) {
    need(arguments, 1, 'constructor', 'Request');
    init ??= {};
    const from = input instanceof Request ? input.#r : null;
    const parts = from ? from.parts : resolve(usv(input));
    if (!from && (parts[USERNAME] || parts[PASSWORD])) throw new TypeError(`Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: ${input}`);
    let method = init.method !== undefined ? `${init.method}` : from?.method ?? 'GET';
    if (!TOKEN.test(method)) throw new TypeError(`Failed to construct 'Request': '${method}' is not a valid HTTP method.`);
    const upper = method.toUpperCase();
    if (/^(CONNECT|TRACE|TRACK)$/.test(upper)) throw new TypeError(`Failed to construct 'Request': '${method}' HTTP method is unsupported.`);
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/.test(upper)) method = upper;
    const pick = (k, d) => init[k] !== undefined ? `${init[k]}` : from?.[k] ?? d;
    const headers = newHeaders([], 'request');
    for (const [k, v] of init.headers !== undefined ? new Headers(init.headers) : from ? headerList(from.headers) : []) headers.append(k, v);
    const signal = init.signal !== undefined ? init.signal : from?.signal;
    const follow = new AbortSignal(SECRET);
    if (signal) { if (signal.aborted) abortSignal(follow, signal.reason); else signalState(signal).steps.push(() => abortSignal(follow, signal.reason)); }
    this.#r = {
      parts, method, headers, signal: follow,
      mode: pick('mode', 'cors'), credentials: pick('credentials', 'same-origin'), cache: pick('cache', 'default'),
      redirect: pick('redirect', 'follow'), referrer: pick('referrer', 'about:client'), referrerPolicy: pick('referrerPolicy', ''),
      integrity: pick('integrity', ''), keepalive: !!(init.keepalive ?? from?.keepalive), destination: '',
    };
    let body = null;
    if (init.body !== undefined && init.body !== null) {
      if (method === 'GET' || method === 'HEAD') throw new TypeError("Failed to construct 'Request': Request with GET/HEAD method cannot have body.");
      body = toBody(init.body);
      if (body.type && !headers.has('content-type')) headers.append('Content-Type', body.type);
    } else if (from) {
      if (input.bodyUsed) throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used.");
      body = { ...bodies.get(input) };
      if (body.bytes !== null) bodies.get(input).used = true;
    }
    bodies.set(this, { bytes: null, ...body });
  }
  get method() { return this.#r.method; }
  get url() { return this.#r.parts[HREF]; }
  get headers() { return this.#r.headers; }
  get destination() { return this.#r.destination; }
  get referrer() { return this.#r.referrer; }
  get referrerPolicy() { return this.#r.referrerPolicy; }
  get mode() { return this.#r.mode; }
  get credentials() { return this.#r.credentials; }
  get cache() { return this.#r.cache; }
  get redirect() { return this.#r.redirect; }
  get integrity() { return this.#r.integrity; }
  get keepalive() { return this.#r.keepalive; }
  get signal() { return this.#r.signal; }
  get duplex() { return 'half'; }
  get isHistoryNavigation() { return false; }
  clone() {
    if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Request': Request body is already used");
    const used = bodies.get(this).used, r = new Request(this);
    bodies.get(this).used = used;
    return r;
  }
}
extend(Request.prototype, bodyMembers);
expose('Request', Request);

const STATUS = { 200: 'OK', 201: 'Created', 202: 'Accepted', 204: 'No Content', 206: 'Partial Content', 301: 'Moved Permanently', 302: 'Found', 303: 'See Other', 304: 'Not Modified', 307: 'Temporary Redirect', 308: 'Permanent Redirect', 400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 408: 'Request Timeout', 409: 'Conflict', 410: 'Gone', 413: 'Payload Too Large', 415: 'Unsupported Media Type', 422: 'Unprocessable Entity', 429: 'Too Many Requests', 500: 'Internal Server Error', 501: 'Not Implemented', 502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout' };
let newResponse;
class Response {
  #r = { type: 'default', url: '', status: 200, statusText: '', redirected: false };
  #headers = new Headers();
  static {
    newResponse = (r, headers, bytes) => { const x = new Response(); x.#r = r; x.#headers = newHeaders(headers, 'immutable'); bodies.set(x, { bytes }); return x; };
  }
  constructor(body = null, init = {}) {
    init ??= {};
    const status = init.status === undefined ? 200 : init.status & 65535;
    if (status < 200 || status > 599) throw new RangeError(`Failed to construct 'Response': The status provided (${init.status}) is outside the range [200, 599].`);
    this.#r.status = status; this.#r.statusText = `${init.statusText ?? ''}`;
    if (init.headers !== undefined) this.#headers = new Headers(init.headers);
    const b = toBody(body);
    if (body != null) {
      if ([204, 205, 304].includes(status)) throw new TypeError("Failed to construct 'Response': Response with null body status cannot have body");
      if (b.type && !this.#headers.has('content-type')) this.#headers.append('Content-Type', b.type);
    }
    bodies.set(this, b);
  }
  static error() { return newResponse({ type: 'error', url: '', status: 0, statusText: '', redirected: false }, [], null); }
  static redirect(url, status = 302) {
    if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError("Failed to execute 'redirect' on 'Response': Invalid status code");
    return newResponse({ type: 'default', url: '', status, statusText: '', redirected: false }, [['location', resolve(url)[HREF]]], null);
  }
  static json(data, init = {}) {
    const s = JSON.stringify(data);
    if (s === undefined) throw new TypeError("Failed to execute 'json' on 'Response': The data is not JSON serializable");
    const h = new Headers(init?.headers);
    if (!h.has('content-type')) h.append('content-type', 'application/json');
    return new Response(s, { ...init, headers: h });
  }
  get type() { return this.#r.type; }
  get url() { return this.#r.url; }
  get redirected() { return this.#r.redirected; }
  get status() { return this.#r.status; }
  get ok() { return this.#r.status >= 200 && this.#r.status < 300; }
  get statusText() { return this.#r.statusText; }
  get headers() { return this.#headers; }
  clone() {
    if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
    const b = bodies.get(this);
    const r = newResponse(this.#r, headerList(this.#headers).map((h) => [...h]), b.bytes);
    r.#headers = newHeaders(headerList(this.#headers).map((h) => [...h]), 'none');
    const s = b.streamed ?? b.stream;
    if (s) { const [x, y] = s.tee(); b.streamed = b.stream = x; bodies.set(r, { stream: y, streamed: y }); }
    return r;
  }
}
extend(Response.prototype, bodyMembers);
expose('Response', Response);

const SAFE = new Set(['accept', 'accept-language', 'content-language', 'content-type', 'range']);
const EXPOSED = new Set(['cache-control', 'content-language', 'content-length', 'content-type', 'expires', 'last-modified', 'pragma']);
const isSafe = ([n, v]) => SAFE.has(n) && v.length <= 128 && (n !== 'content-type' || /^\s*(application\/x-www-form-urlencoded|multipart\/form-data|text\/plain)\s*(;|$)/i.test(v));

const CACHE_MODES = ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'];

/** One request with the rules that keep the data of other sites private.
 * Calls back with an error, or type, status, url, headers, bytes. */
function load({ sync = false, parts, method, headers, body, mode = 'cors', credentials = 'same-origin', redirect = 'follow', cache = 'default', background = true }, done) {
  let id = 0, stopped = false;
  const fail = (why) => { if (!stopped) done(why ?? 'Failed to fetch'); };
  const self = origin(), later = sync ? (f) => f() : queueMicrotask;
  const request = sync ? (...a) => { const f = a.pop(); f(...N.fetchNow(...a)); return 0; } : N.fetch;
  const step = (parts, method, body, hops, tainted) => {
    const scheme = parts[PROTOCOL];
    const local = scheme === 'data:' || scheme === 'about:' || scheme === 'blob:' && parts[ORIGIN] === self;
    if (scheme === 'blob:' && !local) return later(() => fail());
    const cross = !local && (tainted || parts[ORIGIN] !== self || self === 'null');
    if (cross && mode === 'same-origin') return later(() => fail());
    const cookies = credentials === 'include' || credentials === 'same-origin' && !cross;
    const checked = cross && mode === 'cors';
    const list = headers.slice();
    if (!list.some((h) => h[0] === 'accept')) list.push(['accept', '*/*']);
    const extra = [];
    if (cross && mode === 'cors' || method !== 'GET' && method !== 'HEAD' && !local) extra.push(['origin', self]);
    extra.push(['sec-fetch-dest', 'empty'], ['sec-fetch-mode', mode], ['sec-fetch-site', cross ? 'cross-site' : 'same-origin']);
    const allowed = (h) => { const o = h.get('access-control-allow-origin'); return o === self || o === '*' && !cookies ? !cookies || h.get('access-control-allow-credentials') === 'true' : false; };
    const go = () => {
      id = request(parts[HREF], method, [...list, ...extra].flat(), body, (cookies ? 0 : 1) | 2 | CACHE_MODES.indexOf(cache) << 4, (err, status, url, pairs, buffer) => {
        if (stopped) return;
        if (err) return fail(err);
        const h = [];
        for (let i = 0; i < pairs.length; i += 2) h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
        const all = newHeaders(h, 'none');
        const location = all.get('location');
        if (checked && !allowed(all)) {
          N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy.`);
          return fail();
        }
        if ([301, 302, 303, 307, 308].includes(status) && location !== null) {
          if (redirect === 'error') return fail();
          if (redirect === 'manual') return done(null, { type: 'opaqueredirect', status: 0, url: parts[HREF], headers: [], bytes: null, redirected: false });
          const next = N.url(location, parts[HREF]);
          if (!next || hops >= 20 || !/^https?:$/.test(next[PROTOCOL])) return fail();
          if (!next[HASH] && parts[HASH]) { const n = N.setUrlPart(next[HREF], 'hash', parts[HASH]); if (n) next.splice(0, next.length, ...n); }
          const get = status === 303 && method !== 'HEAD' || (status === 301 || status === 302) && method === 'POST';
          return step(next, get ? 'GET' : method, get ? null : body, hops + 1, cross && next[ORIGIN] !== parts[ORIGIN]);
        }
        const bytes = new Uint8Array(buffer);
        if (cross && mode === 'no-cors') return done(null, { type: 'opaque', status: 0, url: '', headers: [], bytes: null, redirected: false, bytesFor: bytes });
        let seen = h.filter((x) => x[0] !== 'set-cookie' && x[0] !== 'set-cookie2');
        if (cross) {
          const more = (all.get('access-control-expose-headers') ?? '').toLowerCase().split(',').map((x) => x.trim());
          seen = seen.filter((x) => EXPOSED.has(x[0]) || more.includes(x[0]) || more.includes('*') && !cookies);
        }
        const empty = method === 'HEAD' || [101, 204, 205, 304].includes(status);
        done(null, { type: cross ? 'cors' : 'basic', status, url: parts[HREF].split('#')[0], headers: seen, bytes: empty ? null : bytes, redirected: hops > 0 });
      });
    };
    const unsafe = headers.filter((h) => !isSafe(h)).map((h) => h[0]).sort();
    if (!checked || /^(GET|HEAD|POST)$/.test(method) && !unsafe.length) return go();
    // Ask the other site first.
    const ask = ['accept', '*/*', 'origin', self, 'access-control-request-method', method];
    if (unsafe.length) ask.push('access-control-request-headers', [...new Set(unsafe)].join(','));
    id = request(parts[HREF], 'OPTIONS', ask, null, 3, (err, status, url, pairs) => {
      if (stopped) return;
      const h = [];
      if (!err) for (let i = 0; i < pairs.length; i += 2) h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
      const all = newHeaders(h, 'none');
      const list = (n) => (all.get(n) ?? '').toLowerCase().split(',').map((x) => x.trim());
      const methods = list('access-control-allow-methods'), names = list('access-control-allow-headers');
      const any = (l) => l.includes('*') && !cookies;
      const ok = !err && status >= 200 && status < 300 && allowed(all)
        && (/^(GET|HEAD|POST)$/.test(method) || methods.includes(method.toLowerCase()) || any(methods))
        && unsafe.every((n) => names.includes(n) || any(names) && n !== 'authorization');
      if (ok) return go();
      N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy: the preflight request was refused.`);
      fail();
    });
  };
  step(parts, method, body, 0, false);
  return () => { stopped = true; N.abort(id); };
}

extend(global, {
  fetch(input, init = undefined) {
    return new Promise((yes, no) => {
      need(arguments, 1, 'fetch', 'Window');
      const r = new Request(input, init), s = requestState(r);
      if (s.signal.aborted) return no(s.signal.reason);
      let stop = null;
      const fail = () => no(new TypeError('Failed to fetch'));
      const send = (bytes) => {
        if (s.signal.aborted) return;
        stop = load({ ...s, headers: headerList(s.headers), body: bytes }, (err, x) => {
          if (err) return fail();
          yes(newResponse({ type: x.type, url: x.url, status: x.status, statusText: STATUS[x.status] ?? '', redirected: x.redirected }, x.headers, x.bytes));
        });
      };
      signalState(s.signal).steps.push(() => { stop?.(); no(s.signal.reason); });
      const b = bodies.get(r);
      if (b.stream || b.streamed) consume(r, 'fetch').then(send, no); else { const bytes = b.bytes; send(bytes); }
    });
  },
});

class XMLHttpRequestEventTarget extends EventTarget { constructor(key) { secret(key); super(); } }
N.handlers(XMLHttpRequestEventTarget.prototype, ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']);
expose('XMLHttpRequestEventTarget', XMLHttpRequestEventTarget);
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
expose('XMLHttpRequestUpload', XMLHttpRequestUpload);
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  #state = 0; #method; #parts; #headers = []; #type = ''; #timeout = 0; #credentials = false; #mime = null;
  #sent = false; #r = null; #bytes = null; #cached; #stop = null; #timer = 0; #upload = new XMLHttpRequestUpload(SECRET); #sync = false;
  constructor() { super(SECRET); }
  get readyState() { return this.#state; }
  get timeout() { return this.#timeout; } set timeout(v) { this.#timeout = Number(v) || 0; }
  get withCredentials() { return this.#credentials; } set withCredentials(v) { this.#credentials = !!v; }
  get upload() { return this.#upload; }
  get responseURL() { return this.#r?.url ?? ''; }
  get status() { return this.#r?.status ?? 0; }
  get statusText() { return STATUS[this.status] ?? ''; }
  get responseType() { return this.#type; }
  set responseType(v) {
    if (this.#state >= 3) throw error('InvalidStateError', "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.");
    v = `${v}`;
    if (['', 'arraybuffer', 'blob', 'document', 'json', 'text'].includes(v)) this.#type = v;
  }
  open(method, url, async = true) {
    need(arguments, 2, 'open', 'XMLHttpRequest');
    method = `${method}`;
    if (!TOKEN.test(method)) throw error('SyntaxError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' is not a valid HTTP method.`);
    if (/^(CONNECT|TRACE|TRACK)$/i.test(method)) throw error('SecurityError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' HTTP method is unsupported.`);
    const parts = N.resolve(usv(url));
    if (!parts) throw error('SyntaxError', "Failed to execute 'open' on 'XMLHttpRequest': Invalid URL");
    this.#stop?.(); clearTimeout(this.#timer);
    this.#method = /^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/i.test(method) ? method.toUpperCase() : method;
    this.#parts = parts; this.#headers = []; this.#sent = false; this.#r = null; this.#bytes = null; this.#cached = undefined; this.#sync = !async;
    this.#to(1);
  }
  #to(state) { this.#state = state; N.fire(this, 'readystatechange'); }
  #progress(target, kind, loaded = 0, total = 0) { N.fire(target, new ProgressEvent(kind, { lengthComputable: total > 0, loaded, total })); }
  setRequestHeader(name, value) {
    need(arguments, 2, 'setRequestHeader', 'XMLHttpRequest');
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.");
    name = `${name}`.toLowerCase(); value = `${value}`.trim();
    if (!TOKEN.test(name) || /[\0\r\n]/.test(value)) throw error('SyntaxError', `Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '${name}' is not a valid HTTP header field name.`);
    if (isForbidden(name)) { N.log('error', `Refused to set unsafe header "${name}"`); return; }
    const old = this.#headers.find((h) => h[0] === name);
    if (old) old[1] += `, ${value}`; else this.#headers.push([name, value]);
  }
  overrideMimeType(type) { this.#mime = `${type}`; }
  send(body = null) {
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
    let bytes = null;
    if (this.#method !== 'GET' && this.#method !== 'HEAD' && body != null) {
      const isDoc = body instanceof Document;
      const b = toBody(isDoc ? N.serializeXML(body) : body);
      const type = isDoc ? 'application/xml;charset=UTF-8' : b.type;
      bytes = b.bytes;
      const own = this.#headers.find((h) => h[0] === 'content-type');
      if (!own && type) this.#headers.push(['content-type', type]);
    }
    this.#sent = true;
    if (!this.#sync) this.#progress(this, 'loadstart');
    if (bytes && !this.#sync) this.#progress(this.#upload, 'loadstart', 0, bytes.length);
    if (this.#state !== 1 || !this.#sent) return;
    if (this.#timeout) this.#timer = setTimeout(() => this.#end('timeout'), this.#timeout);
    if (this.#sync) return this.#now(bytes);
    this.#stop = load({ parts: this.#parts, method: this.#method, headers: this.#headers, body: bytes, credentials: this.#credentials ? 'include' : 'same-origin' }, (err, r) => {
      if (err) return this.#end('error');
      if (bytes) for (const k of ['progress', 'load', 'loadend']) this.#progress(this.#upload, k, bytes.length, bytes.length);
      this.#r = r;
      this.#to(2);
      if (this.#state !== 2) return;
      this.#bytes = r.bytes ?? new Uint8Array(0);
      const n = this.#bytes.length;
      this.#to(3);
      if (this.#state !== 3) return;
      this.#progress(this, 'progress', n, n);
      this.#finish(); this.#state = 4;
      N.fire(this, 'readystatechange');
      this.#progress(this, 'load', n, n);
      this.#progress(this, 'loadend', n, n);
    });
  }
  /** The synchronous kind, which has hardly any events. */
  #now(bytes) {
    let failed = false;
    load({ sync: true, parts: this.#parts, method: this.#method, headers: this.#headers, body: bytes, credentials: this.#credentials ? 'include' : 'same-origin' }, (err, r) => {
      if (err) { failed = true; return; }
      this.#r = r; this.#bytes = r.bytes ?? new Uint8Array(0);
    });
    this.#finish(); this.#state = 4;
    if (failed) { this.#r = null; throw error('NetworkError', `Failed to execute 'send' on 'XMLHttpRequest': Failed to load '${this.#parts[HREF]}'.`); }
    N.fire(this, 'readystatechange');
    const n = this.#bytes.length;
    this.#progress(this, 'load', n, n); this.#progress(this, 'loadend', n, n);
  }
  #finish() { clearTimeout(this.#timer); this.#stop = null; this.#sent = false; }
  #end(kind) {
    this.#stop?.(); this.#finish(); this.#r = null; this.#bytes = null;
    this.#to(4);
    this.#progress(this, kind); this.#progress(this, 'loadend');
  }
  abort() {
    if (this.#stop) this.#end('abort');
    if (this.#state === 4) this.#state = 0;
    this.#r = null; this.#bytes = null;
  }
  getResponseHeader(name) { name = `${name}`.toLowerCase(); const l = (this.#r?.headers ?? []).filter((h) => h[0] === name); return l.length ? l.map((h) => h[1]).join(', ') : null; }
  getAllResponseHeaders() {
    if (!this.#r) return '';
    const names = [...new Set(this.#r.headers.map((h) => h[0]))].sort();
    return names.map((n) => `${n}: ${this.getResponseHeader(n)}\r\n`).join('');
  }
  #contentType() { return this.#mime ?? this.getResponseHeader('content-type') ?? ''; }
  get responseText() {
    if (this.#type !== '' && this.#type !== 'text') throw error('InvalidStateError', `Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '${this.#type}').`);
    return this.#bytes ? N.decodeText(this.#bytes, this.#contentType()) : '';
  }
  get responseXML() {
    if (this.#type !== '' && this.#type !== 'document') throw error('InvalidStateError', `Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '${this.#type}').`);
    return this.#document(this.#type === 'document');
  }
  #document(html) {
    if (this.#state !== 4 || !this.#bytes) return null;
    if (this.#cached !== undefined) return this.#cached;
    const type = this.#contentType().toLowerCase(), text = N.decodeText(this.#bytes, type);
    let d = null;
    if (type.startsWith('text/html')) d = html ? N.parseHTML(text) : null;
    else if (!type || /[/+]xml/.test(type)) { d = N.parseXML(text, type.split(';')[0].trim() || 'text/xml'); if (typeof d === 'string') d = null; }
    if (d) N.documentUrl(d, this.responseURL);
    return this.#cached = d;
  }
  get response() {
    if (this.#type === '' || this.#type === 'text') return this.responseText;
    if (this.#state !== 4 || !this.#bytes) return null;
    if (this.#type === 'document') return this.#document(true);
    if (this.#cached === undefined) switch (this.#type) {
      case 'arraybuffer': this.#cached = this.#bytes.slice().buffer; break;
      case 'blob': this.#cached = new Blob(SECRET, { bytes: this.#bytes, type: this.#contentType() }); break;
      case 'json': try { this.#cached = JSON.parse(decodeUtf8(this.#bytes)); } catch { this.#cached = null; }
    }
    return this.#cached;
  }
}
constants(XMLHttpRequest, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });
N.handlers(XMLHttpRequest.prototype, ['readystatechange']);
expose('XMLHttpRequest', XMLHttpRequest);

class EventSource extends EventTarget {
  #url; #state = 0; #stop = null; #last = ''; #credentials; #timer = 0; #wait = 3000;
  constructor(url, init = {}) { super(); const p = N.resolve(usv(url)); if (!p) throw error('SyntaxError', `Failed to construct 'EventSource': Cannot open an EventSource to '${url}'. The URL is invalid.`); this.#url = p[HREF]; this.#credentials = !!init?.withCredentials; this.#connect(); }
  get url() { return this.#url; } get readyState() { return this.#state; } get withCredentials() { return this.#credentials; }
  #connect() {
    const headers = [['accept', 'text/event-stream'], ['cache-control', 'no-cache']];
    if (this.#last) headers.push(['last-event-id', this.#last]);
    this.#stop = load({ parts: N.url(this.#url), method: 'GET', headers, body: null, credentials: this.#credentials ? 'include' : 'same-origin' }, (err, r) => {
      if (this.#state === 2) return;
      if (err || r.status !== 200 || !r.headers.some((h) => h[0] === 'content-type' && h[1].startsWith('text/event-stream'))) { this.#state = err ? 0 : 2; N.fire(this, 'error'); if (err) this.#again(); return; }
      this.#state = 1; N.fire(this, 'open');
      for (const block of decodeUtf8(r.bytes).split(/\r\n\r\n|\n\n|\r\r/)) {
        let data = [], kind = 'message';
        for (const line of block.split(/\r\n|\n|\r/)) {
          const i = line.indexOf(':'), k = i < 0 ? line : line.slice(0, i), v = i < 0 ? '' : line.slice(i + 1).replace(/^ /, '');
          if (k === 'data') data.push(v); else if (k === 'event') kind = v; else if (k === 'id') this.#last = v; else if (k === 'retry' && /^\d+$/.test(v)) this.#wait = Number(v);
        }
        if (data.length) N.fire(this, new MessageEvent(kind, { data: data.join('\n'), origin: N.url(this.#url)[ORIGIN], lastEventId: this.#last }));
      }
      if (this.#state === 2) return;
      this.#state = 0; N.fire(this, 'error'); this.#again();
    });
  }
  #again() { this.#timer = setTimeout(() => this.#connect(), this.#wait); }
  close() { this.#state = 2; this.#stop?.(); clearTimeout(this.#timer); }
}
constants(EventSource, { CONNECTING: 0, OPEN: 1, CLOSED: 2 });
N.handlers(EventSource.prototype, ['open', 'message', 'error']);
expose('EventSource', EventSource);

const liveSockets = new Set(); // Connections stay while something can still come from them.
class WebSocket extends EventTarget {
  #url; #id; #origin; #state = 0; #type = 'blob'; #protocol = ''; #unsent = 0;
  constructor(url, protocols = []) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
    super();
    url = usv(url);
    const list = protocols !== null && typeof protocols === 'object' && callable(protocols[Symbol.iterator]) ? [...protocols].map((p) => `${p}`) : [`${protocols}`];
    const p = N.url(url, N.baseUrl());
    if (!p) throw error('SyntaxError', `Failed to construct 'WebSocket': The URL '${url}' is invalid.`);
    const u = new URL(p[HREF]);
    if (u.protocol === 'http:') u.protocol = 'ws:'; else if (u.protocol === 'https:') u.protocol = 'wss:';
    if (u.protocol !== 'ws:' && u.protocol !== 'wss:') throw error('SyntaxError', `Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${u.protocol.slice(0, -1)}' is not allowed.`);
    if (u.href.includes('#')) throw error('SyntaxError', `Failed to construct 'WebSocket': The URL contains a fragment identifier ('${u.hash.slice(1)}'). Fragment identifiers are not allowed in WebSocket URLs.`);
    for (const x of list) if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(x)) throw error('SyntaxError', `Failed to construct 'WebSocket': The subprotocol '${x}' is invalid.`);
    if (new Set(list).size !== list.length) throw error('SyntaxError', "Failed to construct 'WebSocket': The subprotocol list contains duplicates.");
    this.#url = u.href; this.#origin = u.origin;
    liveSockets.add(this);
    this.#id = N.socket(u.href, list, (kind, a, reason, wasClean) => {
      switch (kind) {
        case 'open': if (this.#state !== 0) return; this.#state = 1; this.#protocol = a; N.fire(this, 'open'); break;
        case 'text': case 'binary':
          if (this.#state !== 1) return;
          N.fire(this, new MessageEvent('message', { data: kind === 'text' ? a : this.#type === 'blob' ? new Blob([a]) : a, origin: this.#origin }));
          break;
        case 'close': {
          this.#state = 3; liveSockets.delete(this);
          if (!wasClean) N.fire(this, 'error');
          N.fire(this, new global.CloseEvent('close', { code: a, reason, wasClean }));
        }
      }
    });
  }
  get url() { return this.#url; } get readyState() { return this.#state; } get bufferedAmount() { return N.socketBuffered(this.#id) + this.#unsent; }
  get extensions() { return ''; } get protocol() { return this.#protocol; }
  get binaryType() { return this.#type; } set binaryType(v) { v = `${v}`; if (v === 'blob' || v === 'arraybuffer') this.#type = v; }
  send(data) {
    if (arguments.length === 0) throw new TypeError("Failed to execute 'send' on 'WebSocket': 1 argument required, but only 0 present.");
    if (this.#state === 0) throw error('InvalidStateError', "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.");
    const b = data instanceof Blob ? blobBytes(data) : N.kind(data) === 'buffer' || N.kind(data) === 'view' ? data : usv(data);
    if (this.#state === 1) N.socketSend(this.#id, b);
    else this.#unsent += typeof b === 'string' ? encodeText(b).length : b.byteLength;
  }
  close(code = undefined, reason = undefined) {
    if (code !== undefined) {
      code = Math.max(0, Math.min(65535, Math.round(+code) || 0));
      if (code !== 1000 && !(code >= 3000 && code <= 4999)) throw error('InvalidAccessError', `Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`);
    }
    if (reason !== undefined) {
      reason = usv(reason);
      if (encodeText(reason).length > 123) throw error('SyntaxError', "Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.");
    }
    if (this.#state >= 2) return;
    this.#state = 2;
    N.socketClose(this.#id, code ?? (reason ? 1000 : undefined), reason ?? '');
  }
}
Object.defineProperty(WebSocket, 'length', { value: 1, configurable: true });
constants(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
N.handlers(WebSocket.prototype, ['open', 'message', 'error', 'close']);
expose('WebSocket', WebSocket);
