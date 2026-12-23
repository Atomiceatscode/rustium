// ---- streams -------------------------------------------------------------

// The Streams Standard, step by step: https://streams.spec.whatwg.org. What
// pages see are thin objects. Their state is in plain objects that only this
// code can reach, and the algorithms work on those alone, so nothing that a
// page does to the global object matters here.

const streams = (() => {
const { promiseNew: pending, promiseResolve: resolve, promiseReject: reject, promiseThen: chain, promiseReact: react,
  promiseHandled: handled, promisePending: isPending } = N;
const { apply } = Reflect, { create, defineProperty } = Object;
const resolvedWith = (v) => { const p = pending(); resolve(p, v); return p; };
const rejectedWith = (e) => { const p = pending(); reject(p, e); return p; };
const quietly = (e) => { const p = rejectedWith(e); handled(p); return p; };
/** Calls a function of the page that should return a promise. */
const invoke = (f, self, ...args) => { try { return resolvedWith(apply(f, self, args)); } catch (e) { return rejectedWith(e); } };
const nothing = () => resolvedWith(undefined);

// All realms share these, as their objects can be used with each other's
// methods.
const maps = N.shared();
if (!maps.readable) for (const n of ['readable', 'writable', 'transform', 'reader', 'byobReader', 'writer', 'plain', 'bytes', 'request', 'sink', 'changer', 'iterator']) maps[n] = new WeakMap();
const state = (map, o) => { const s = map.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
/** The object that a page gets for some state. */
const wrap = (s, map, cls) => { if (!s.object) map.set(s.object = create(cls.prototype), s); return s.object; };

// Reading arguments as Web IDL says.
const dictionary = (v, what) => {
  if (v === undefined || v === null) return {};
  if (typeof v !== 'object' && typeof v !== 'function') throw new TypeError(`The provided value is not of type '${what}'.`);
  return v;
};
const method = (o, name, what) => {
  const f = o[name];
  if (f !== undefined && !callable(f)) throw new TypeError(`Failed to read the '${name}' property from '${what}': The provided value is not a function.`);
  return f;
};
const enforceRange = (v, what) => {
  v = +v;
  if (!isFinite(v)) throw new TypeError(`${what} is not a finite number.`);
  v = Math.trunc(v);
  if (v < 0 || v > Number.MAX_SAFE_INTEGER) throw new TypeError(`${what} is outside the accepted range.`);
  return v;
};
/** Mark and measure of a queuing strategy. */
function strategyOf(strategy, mark) {
  strategy = dictionary(strategy, 'QueuingStrategy');
  let highWaterMark = strategy.highWaterMark;
  if (highWaterMark !== undefined) highWaterMark = +highWaterMark;
  const size = method(strategy, 'size', 'QueuingStrategy');
  return {
    size,
    mark: (normal = mark) => {
      if (highWaterMark === undefined) return normal;
      if (!(highWaterMark >= 0)) throw new RangeError("A queuing strategy's highWaterMark property must be a nonnegative, non-NaN number");
      return highWaterMark;
    },
    measure: size === undefined ? () => 1 : (chunk) => +apply(size, undefined, [chunk]),
  };
}

// Views and their buffers.
const getter = (o, name) => { const f = Object.getOwnPropertyDescriptor(o, name).get; return (v) => apply(f, v, []); };
const Typed = Object.getPrototypeOf(Uint8Array.prototype);
const typeOf = getter(Typed, Symbol.toStringTag), bufferLength = getter(ArrayBuffer.prototype, 'byteLength');
const isDetached = getter(ArrayBuffer.prototype, 'detached'), isResizable = getter(ArrayBuffer.prototype, 'resizable');
const typed = ['buffer', 'byteOffset', 'byteLength', 'length'].map((n) => getter(Typed, n));
const viewed = ['buffer', 'byteOffset', 'byteLength'].map((n) => getter(DataView.prototype, n));
const { transferToFixedLength, slice: sliceBuffer } = ArrayBuffer.prototype, setBytes = Typed.set, isView = ArrayBuffer.isView;
const TYPES = {};
for (const n of ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float16Array', 'Float32Array', 'Float64Array', 'BigInt64Array', 'BigUint64Array'])
  if (global[n]) TYPES[n] = [global[n], global[n].BYTES_PER_ELEMENT];
/** Buffer, offset, length in bytes and in elements, constructor and size of
 * the elements. */
function viewParts(view) {
  const type = typeOf(view);
  if (type === undefined) { const n = viewed[2](view); return [viewed[0](view), viewed[1](view), n, n, DataView, 1]; }
  return [typed[0](view), typed[1](view), typed[2](view), typed[3](view), ...TYPES[type]];
}
const isBuffer = (b) => { try { bufferLength(b); return true; } catch { return false; } };
/** Refuses what is not a view of a buffer that could be moved. */
function needView(v, where) {
  if (!isView(v)) throw new TypeError(`Failed to execute ${where}: parameter 1 is not of type 'ArrayBufferView'.`);
  const b = typeOf(v) === undefined ? viewed[0](v) : typed[0](v);
  if (!isBuffer(b)) throw new TypeError(`Failed to execute ${where}: The provided ArrayBufferView value must not be shared.`);
  if (isResizable(b)) throw new TypeError(`Failed to execute ${where}: The provided ArrayBufferView value must not be resizable.`);
  return v;
}
/** Moves a buffer to a new object. */
const transfer = (b) => {
  if (isDetached(b)) throw new TypeError('Cannot transfer a detached ArrayBuffer');
  return apply(transferToFixedLength, b, []);
};
const copyBytes = (to, at, from, start, n) => apply(setBytes, new Uint8Array(to, at, n), [new Uint8Array(from, start, n)]);
const cloneBytes = (view) => { const [b, at, n] = viewParts(view); return new Uint8Array(apply(sliceBuffer, b, [at, at + n])); };

// Queues whose parts have sizes.
function enqueueSized(c, value, size) {
  if (!(size >= 0) || size === Infinity) throw new RangeError("The return value of a queuing strategy's size function must be a finite, non-NaN, non-negative number");
  c.queue.push({ value, size });
  c.total += size;
}
function dequeue(c) {
  const { value, size } = c.queue.shift();
  c.total -= size;
  if (c.total < 0) c.total = 0;
  return value;
}
const resetQueue = (c) => { c.queue = []; c.total = 0; };

// ---- readable streams

/** Options that nobody can add to through `Object.prototype`. */
const plain = (o) => Object.setPrototypeOf(o, null);
const newReadable = () => ({ object: null, home, state: 'readable', reader: null, error: undefined, disturbed: false, controller: null });
const isLocked = (s) => s.reader !== null;
const byDefault = (s) => s.reader !== null && !s.reader.byob, byBytes = (s) => s.reader !== null && s.reader.byob;

function cancelStream(s, reason) {
  s.disturbed = true;
  if (s.state === 'closed') return nothing();
  if (s.state === 'errored') return rejectedWith(s.error);
  closeStream(s);
  if (byBytes(s)) for (const r of s.reader.requests.splice(0)) r.close(undefined);
  return chain(s.controller.cancelSteps(reason), () => undefined);
}
function closeStream(s) {
  s.state = 'closed';
  const r = s.reader;
  if (!r) return;
  resolve(r.closed);
  if (!r.byob) for (const q of r.requests.splice(0)) q.close();
}
function failStream(s, e) {
  s.state = 'errored'; s.error = e;
  const r = s.reader;
  if (!r) return;
  reject(r.closed, e); handled(r.closed);
  for (const q of r.requests.splice(0)) q.error(e);
}

function newReader(s, byob) {
  if (isLocked(s)) throw new TypeError('ReadableStreamReader constructor can only accept readable streams that are not yet locked to a reader');
  if (byob && !s.controller.isBytes) throw new TypeError('Cannot use a BYOB reader with a non-byte stream');
  const r = { object: null, stream: s, byob, requests: [], closed: null };
  s.reader = r;
  r.closed = s.state === 'readable' ? pending() : s.state === 'closed' ? nothing() : quietly(s.error);
  return r;
}
const readerGone = () => new TypeError('This readable stream reader has been released and cannot be used to read from its previous owner stream');
const writerGone = () => new TypeError('This writable stream writer has been released and cannot be used to write to its previous owner stream');
function releaseReader(r) {
  const s = r.stream, e = readerGone();
  if (s.state !== 'readable') r.closed = pending();
  reject(r.closed, e); handled(r.closed);
  s.controller.releaseSteps();
  s.reader = null; r.stream = null;
  for (const q of r.requests.splice(0)) q.error(e);
}
function readInto(r, request) {
  const s = r.stream;
  s.disturbed = true;
  if (s.state === 'closed') request.close();
  else if (s.state === 'errored') request.error(s.error);
  else s.controller.pullSteps(request);
}
function readView(r, view, min, request) {
  const s = r.stream;
  s.disturbed = true;
  if (s.state === 'errored') request.error(s.error);
  else s.controller.pullInto(view, min, request);
}
/** Someone who waits for a chunk through a promise. */
class PromiseRequest {
  constructor(p) { this.p = p; }
  chunk(value) { resolve(this.p, { value, done: false }); }
  close(value) { resolve(this.p, { value, done: true }); }
  error(e) { reject(this.p, e); }
}

/** What both kinds of controllers have in common. */
class Controller {
  object = null; queue = []; total = 0; started = false; closing = false; pulling = false; again = false; measure = undefined;
  constructor(s, pull, cancel, mark) { this.stream = s; this.pull = pull; this.cancel = cancel; this.mark = mark; s.controller = this; }
  start(f) {
    react(resolvedWith(f()), () => { this.started = true; this.callPull(); }, (e) => this.fail(e));
  }
  shouldPull() {
    if (!this.canClose() || !this.started) return false;
    return isLocked(this.stream) && this.stream.reader.requests.length > 0 || this.room() > 0;
  }
  callPull() {
    if (!this.shouldPull()) return;
    if (this.pulling) { this.again = true; return; }
    this.pulling = true;
    react(this.pull(), () => { this.pulling = false; if (this.again) { this.again = false; this.callPull(); } }, (e) => this.fail(e));
  }
  room() { const s = this.stream.state; return s === 'errored' ? null : s === 'closed' ? 0 : this.mark - this.total; }
  canClose() { return !this.closing && this.stream.state === 'readable'; }
  clear() { this.pull = this.cancel = this.measure = undefined; }
}
class PlainController extends Controller {
  isBytes = false;
  constructor(s, pull, cancel, mark, measure) { super(s, pull, cancel, mark); this.measure = measure; }
  close() {
    if (!this.canClose()) return;
    this.closing = true;
    if (!this.queue.length) { this.clear(); closeStream(this.stream); }
  }
  enqueue(chunk) {
    if (!this.canClose()) return;
    const s = this.stream;
    if (isLocked(s) && s.reader.requests.length) s.reader.requests.shift().chunk(chunk);
    else try { enqueueSized(this, chunk, this.measure(chunk)); } catch (e) { this.fail(e); throw e; }
    this.callPull();
  }
  fail(e) {
    if (this.stream.state !== 'readable') return;
    resetQueue(this); this.clear(); failStream(this.stream, e);
  }
  cancelSteps(reason) { resetQueue(this); const p = this.cancel(reason); this.clear(); return p; }
  pullSteps(request) {
    const s = this.stream;
    if (this.queue.length) {
      const chunk = dequeue(this);
      if (this.closing && !this.queue.length) { this.clear(); closeStream(s); } else this.callPull();
      request.chunk(chunk);
    } else { s.reader.requests.push(request); this.callPull(); }
  }
  releaseSteps() {}
}
class ByteController extends Controller {
  isBytes = true; request = null; pulls = [];
  constructor(s, pull, cancel, mark, allocate) { super(s, pull, cancel, mark); this.allocate = allocate; }
  dropRequest() { const r = this.request; if (r) { r.controller = null; r.view = null; this.request = null; } }
  dropPulls() { this.dropRequest(); this.pulls = []; }
  byobRequest() {
    if (!this.request && this.pulls.length) {
      const d = this.pulls[0];
      this.request = { object: null, controller: this, view: new Uint8Array(d.buffer, d.at + d.filled, d.length - d.filled) };
    }
    return this.request;
  }
  close() {
    if (!this.canClose()) return;
    if (this.total > 0) { this.closing = true; return; }
    if (this.pulls.length && this.pulls[0].filled % this.pulls[0].size) {
      const e = new TypeError('Insufficient bytes to fill elements in the given buffer');
      this.fail(e); throw e;
    }
    this.clear(); closeStream(this.stream);
  }
  enqueue(chunk) {
    if (!this.canClose()) return;
    const s = this.stream, [buffer, at, length] = viewParts(chunk);
    if (isDetached(buffer)) throw new TypeError('Cannot enqueue a chunk with a detached buffer');
    const moved = transfer(buffer), first = this.pulls[0];
    if (first) {
      if (isDetached(first.buffer)) throw new TypeError("The BYOB request's buffer has been detached");
      this.dropRequest();
      first.buffer = transfer(first.buffer);
      if (first.kind === 'none') this.enqueueDetached(first);
    }
    if (byDefault(s)) {
      const l = s.reader.requests;
      while (l.length && this.total > 0) this.fillRequest(l.shift());
      if (l.length) {
        if (this.pulls.length) this.shift();
        l.shift().chunk(new Uint8Array(moved, at, length));
      } else this.push(moved, at, length);
    } else {
      this.push(moved, at, length);
      if (byBytes(s)) this.commitAll(this.fillPulls());
    }
    this.callPull();
  }
  push(buffer, at, length) { this.queue.push({ buffer, at, length }); this.total += length; }
  pushCopy(buffer, at, length) {
    let copy;
    try { copy = apply(sliceBuffer, buffer, [at, at + length]); } catch (e) { this.fail(e); throw e; }
    this.push(copy, 0, length);
  }
  enqueueDetached(d) { if (d.filled > 0) this.pushCopy(d.buffer, d.at, d.filled); this.shift(); }
  shift() { this.dropRequest(); return this.pulls.shift(); }
  fail(e) {
    if (this.stream.state !== 'readable') return;
    this.dropPulls(); resetQueue(this); this.clear(); failStream(this.stream, e);
  }
  cancelSteps(reason) { this.dropPulls(); resetQueue(this); const p = this.cancel(reason); this.clear(); return p; }
  /** Gives a chunk of the queue to a default reader. */
  fillRequest(request) {
    const { buffer, at, length } = this.queue.shift();
    this.total -= length;
    this.drained();
    request.chunk(new Uint8Array(buffer, at, length));
  }
  drained() { if (this.total === 0 && this.closing) { this.clear(); closeStream(this.stream); } else this.callPull(); }
  pullSteps(request) {
    if (this.total > 0) return this.fillRequest(request);
    if (this.allocate !== undefined) {
      let buffer;
      try { buffer = new ArrayBuffer(this.allocate); } catch (e) { return request.error(e); }
      this.pulls.push({ buffer, whole: this.allocate, at: 0, length: this.allocate, filled: 0, least: 1, size: 1, cls: Uint8Array, kind: 'default' });
    }
    this.stream.reader.requests.push(request);
    this.callPull();
  }
  releaseSteps() { if (this.pulls.length) { this.pulls[0].kind = 'none'; this.pulls.length = 1; } }
  /** Copies from the queue to a view that waits. Says whether that is enough. */
  fill(d) {
    const max = Math.min(this.total, d.length - d.filled), most = d.filled + max, aligned = most - most % d.size;
    const ready = aligned >= d.least;
    let left = ready ? aligned - d.filled : max;
    while (left > 0) {
      const head = this.queue[0], n = Math.min(left, head.length);
      copyBytes(d.buffer, d.at + d.filled, head.buffer, head.at, n);
      if (head.length === n) this.queue.shift(); else { head.at += n; head.length -= n; }
      this.total -= n; d.filled += n; left -= n;
    }
    return ready;
  }
  fillPulls() {
    const done = [];
    while (this.pulls.length && this.total > 0) {
      const d = this.pulls[0];
      if (!this.fill(d)) break;
      this.shift(); done.push(d);
    }
    return done;
  }
  convert(d) { return new d.cls(transfer(d.buffer), d.at, d.filled / d.size); }
  commit(d) {
    const s = this.stream, view = this.convert(d), request = s.reader.requests.shift();
    if (s.state === 'closed') request.close(d.kind === 'default' ? undefined : view); else request.chunk(view);
  }
  commitAll(list) { for (const d of list) this.commit(d); }
  pullInto(view, min, request) {
    const s = this.stream, [old, at, length, , cls, size] = viewParts(view);
    let buffer;
    try { buffer = transfer(old); } catch (e) { return request.error(e); }
    const d = { buffer, whole: bufferLength(buffer), at, length, filled: 0, least: min * size, size, cls, kind: 'byob' };
    if (this.pulls.length) { this.pulls.push(d); s.reader.requests.push(request); return; }
    if (s.state === 'closed') return request.close(new cls(buffer, at, 0));
    if (this.total > 0) {
      if (this.fill(d)) { const v = this.convert(d); this.drained(); return request.chunk(v); }
      if (this.closing) {
        const e = new TypeError('Insufficient bytes to fill elements in the given buffer');
        this.fail(e); return request.error(e);
      }
    }
    this.pulls.push(d); s.reader.requests.push(request);
    this.callPull();
  }
  respond(n) {
    const d = this.pulls[0];
    if (this.stream.state === 'closed') {
      if (n !== 0) throw new TypeError('bytesWritten must be 0 when calling respond() on a closed stream');
    } else {
      if (n === 0) throw new TypeError('bytesWritten must be greater than 0 when calling respond() on a readable stream');
      if (d.filled + n > d.length) throw new RangeError('bytesWritten out of range');
    }
    d.buffer = transfer(d.buffer);
    this.responded(n);
  }
  respondWith(view) {
    const d = this.pulls[0], [buffer, at, length] = viewParts(view);
    if (this.stream.state === 'closed') {
      if (length !== 0) throw new TypeError("The view's length must be 0 when calling respondWithNewView() on a closed stream");
    } else if (length === 0) throw new TypeError("The view's length must be greater than 0 when calling respondWithNewView() on a readable stream");
    if (d.at + d.filled !== at) throw new RangeError('The region specified by view does not match byobRequest');
    if (d.whole !== bufferLength(buffer)) throw new RangeError('The buffer of view has different capacity than byobRequest');
    if (d.filled + length > d.length) throw new RangeError('The region specified by view is larger than byobRequest');
    d.buffer = transfer(buffer);
    this.responded(length);
  }
  responded(n) {
    const s = this.stream, d = this.pulls[0];
    this.dropRequest();
    if (s.state === 'closed') {
      if (d.kind === 'none') this.shift();
      if (byBytes(s)) {
        const l = [], k = s.reader.requests.length;
        while (l.length < k) l.push(this.shift());
        this.commitAll(l);
      }
    } else {
      d.filled += n;
      if (d.kind === 'none') { this.enqueueDetached(d); this.commitAll(this.fillPulls()); } else if (d.filled >= d.least) {
        this.shift();
        const rest = d.filled % d.size;
        if (rest) { const end = d.at + d.filled; this.pushCopy(d.buffer, end - rest, rest); }
        d.filled -= rest;
        const l = this.fillPulls();
        this.commit(d); this.commitAll(l);
      }
    }
    this.callPull();
  }
}

/** A stream for the engine's own use. */
function createReadable(how) {
  const { start = () => undefined, pull = nothing, cancel = nothing, mark = 1, measure = () => 1 } = plain(how);
  const s = newReadable();
  new PlainController(s, pull, cancel, mark, measure).start(start);
  return s;
}
function createBytes(how) {
  const { pull = nothing, cancel = nothing, mark = 0 } = plain(how);
  const s = newReadable();
  new ByteController(s, pull, cancel, mark, undefined).start(() => undefined);
  return s;
}

/** Splits a stream. With `copies` the second one gets clones of the chunks. */
function tee(s, copies = false) { return s.controller.isBytes ? teeBytes(s) : teePlain(s, copies); }
function teePlain(s, copies) {
  const reader = newReader(s, false), done = pending(), gone = [false, false], reasons = [undefined, undefined];
  let reading = false, again = false, all;
  const pull = () => {
    if (reading) { again = true; return nothing(); }
    reading = true;
    readInto(reader, {
      chunk(chunk) {
        queueMicrotask(() => {
          again = false;
          let second = chunk;
          if (!gone[1] && copies) try { second = clone(chunk); } catch (e) {
            for (const b of all) b.controller.fail(e);
            resolve(done, cancelStream(s, e));
            return;
          }
          if (!gone[0]) all[0].controller.enqueue(chunk);
          if (!gone[1]) all[1].controller.enqueue(second);
          reading = false;
          if (again) pull();
        });
      },
      close() {
        reading = false;
        for (const i of [0, 1]) if (!gone[i]) all[i].controller.close();
        if (!gone[0] || !gone[1]) resolve(done);
      },
      error() { reading = false; },
    });
    return nothing();
  };
  all = [0, 1].map((i) => createReadable({ pull, cancel(reason) {
    gone[i] = true; reasons[i] = reason;
    if (gone[1 - i]) resolve(done, cancelStream(s, [...reasons]));
    return done;
  } }));
  react(reader.closed, undefined, (e) => { for (const b of all) b.controller.fail(e); if (!gone[0] || !gone[1]) resolve(done); });
  return all;
}
function teeBytes(s) {
  let reader = newReader(s, false), reading = false, all;
  const done = pending(), gone = [false, false], reasons = [undefined, undefined], again = [false, false];
  const forward = (r) => react(r.closed, undefined, (e) => {
    if (r !== reader) return;
    for (const b of all) b.controller.fail(e);
    if (!gone[0] || !gone[1]) resolve(done);
  });
  const change = (byob) => { if (reader.byob !== byob) { releaseReader(reader); reader = newReader(s, byob); forward(reader); } };
  const broken = (e) => { for (const b of all) b.controller.fail(e); resolve(done, cancelStream(s, e)); };
  const next = () => { reading = false; if (again[0]) pull(0); else if (again[1]) pull(1); };
  const error = () => { reading = false; };
  const pullPlain = () => {
    change(false);
    readInto(reader, {
      chunk(chunk) {
        queueMicrotask(() => {
          again[0] = again[1] = false;
          let second = chunk;
          if (!gone[0] && !gone[1]) try { second = cloneBytes(chunk); } catch (e) { return broken(e); }
          if (!gone[0]) all[0].controller.enqueue(chunk);
          if (!gone[1]) all[1].controller.enqueue(second);
          next();
        });
      },
      close() {
        reading = false;
        for (const i of [0, 1]) if (!gone[i]) all[i].controller.close();
        for (const b of all) if (b.controller.pulls.length) b.controller.respond(0);
        if (!gone[0] || !gone[1]) resolve(done);
      },
      error,
    });
  };
  const pullView = (view, i) => {
    change(true);
    const into = all[i].controller, other = all[1 - i].controller;
    readView(reader, view, 1, {
      chunk(chunk) {
        queueMicrotask(() => {
          again[0] = again[1] = false;
          if (!gone[1 - i]) {
            let copy;
            try { copy = cloneBytes(chunk); } catch (e) { return broken(e); }
            if (!gone[i]) into.respondWith(chunk);
            other.enqueue(copy);
          } else if (!gone[i]) into.respondWith(chunk);
          next();
        });
      },
      close(chunk) {
        reading = false;
        if (!gone[i]) into.close();
        if (!gone[1 - i]) other.close();
        if (chunk !== undefined) {
          if (!gone[i]) into.respondWith(chunk);
          if (!gone[1 - i] && other.pulls.length) other.respond(0);
        }
        if (!gone[0] || !gone[1]) resolve(done);
      },
      error,
    });
  };
  const pull = (i) => {
    if (reading) { again[i] = true; return nothing(); }
    reading = true;
    const r = all[i].controller.byobRequest();
    if (r) pullView(r.view, i); else pullPlain();
    return nothing();
  };
  all = [0, 1].map((i) => createBytes({ pull: () => pull(i), cancel(reason) {
    gone[i] = true; reasons[i] = reason;
    if (gone[1 - i]) resolve(done, cancelStream(s, [...reasons]));
    return done;
  } }));
  forward(reader);
  return all;
}

function pipe(source, destination, preventClose = false, preventAbort = false, preventCancel = false, signal = undefined) {
  const reader = newReader(source, false), writer = newWriter(destination), result = pending();
  source.disturbed = true;
  let stopping = false, writing = nothing(), stop = null;
  const finish = (failed, e) => {
    releaseWriter(writer); releaseReader(reader);
    if (stop) { const l = signalState(signal).steps, i = l.indexOf(stop); if (i >= 0) l.splice(i, 1); }
    if (failed) reject(result, e); else resolve(result);
  };
  // Writes that have begun may end first.
  const written = () => { const old = writing; return chain(old, () => old !== writing ? written() : undefined); };
  const shutdown = (action, failed = false, e = undefined) => {
    if (stopping) return;
    stopping = true;
    const rest = () => action ? react(action(), () => finish(failed, e), (e) => finish(true, e)) : finish(failed, e);
    if (destination.state === 'writable' && !closeQueued(destination)) react(written(), rest); else rest();
  };
  if (signal) {
    const s = signalState(signal);
    stop = () => {
      const e = s.reason, all = [];
      if (!preventAbort) all.push(() => destination.state === 'writable' ? abortStream(destination, e) : nothing());
      if (!preventCancel) all.push(() => source.state === 'readable' ? cancelStream(source, e) : nothing());
      shutdown(() => both(all.map((f) => f())), true, e);
    };
    if (s.aborted) { stop(); return result; }
    s.steps.push(stop);
  }
  const loop = () => {
    if (stopping) return;
    const step = () => {
      if (stopping) return;
      readInto(reader, {
        chunk(chunk) {
          // Not at once, as the page may be in the middle of `enqueue`.
          queueMicrotask(() => {
            if (!writer.stream) return;
            writing = chain(writeChunk(writer, chunk), undefined, () => {});
            loop();
          });
        },
        close() {}, error() {},
      });
    };
    if (destination.state === 'writable' && !destination.full) step(); else react(writer.ready, step);
  };
  const sourceFailed = (e) => shutdown(preventAbort ? null : () => abortStream(destination, e), true, e);
  const destinationFailed = (e) => shutdown(preventCancel ? null : () => cancelStream(source, e), true, e);
  const sourceClosed = () => shutdown(preventClose ? null : () => closeWriterQuietly(writer));
  if (source.state === 'errored') sourceFailed(source.error); else react(reader.closed, undefined, sourceFailed);
  if (destination.state === 'errored') destinationFailed(destination.error); else react(writer.closed, undefined, destinationFailed);
  if (source.state === 'closed') sourceClosed(); else react(reader.closed, sourceClosed);
  if (closeQueued(destination) || destination.state === 'closed') destinationFailed(new TypeError('The destination stream closed before all data could be piped to it'));
  loop();
  return result;
}
/** Waits for a few promises. */
function both(list) {
  const p = pending();
  let left = list.length;
  if (!left) resolve(p);
  for (const x of list) react(x, () => { if (!--left) resolve(p); }, (e) => reject(p, e));
  return p;
}

const isReadable = (v) => maps.readable.has(v), isWritable = (v) => maps.writable.has(v);
const readableOf = (o) => state(maps.readable, o), writableOf = (o) => state(maps.writable, o);
/** Runs steps for a method that returns a promise. */
const attempt = (f) => { try { return f(); } catch (e) { return rejectedWith(e); } };
const isSignal = (v) => { try { return !!signalState(v); } catch { return false; } };
function pipeOptions(o) {
  o = dictionary(o, 'StreamPipeOptions');
  const abort = !!o.preventAbort, cancel = !!o.preventCancel, close = !!o.preventClose, signal = o.signal;
  if (signal !== undefined && !isSignal(signal)) throw new TypeError("Failed to read the 'signal' property from 'StreamPipeOptions': Failed to convert value to 'AbortSignal'.");
  return [close, abort, cancel, signal];
}
/** The optional object that a constructor takes. */
const objectArg = (v, name) => {
  if (v !== undefined && (v === null || typeof v !== 'object' && !callable(v))) throw new TypeError(`Failed to construct '${name}': parameter 1 is not of type 'object'.`);
  return v ?? null;
};

class ReadableStream {
  constructor(underlyingSource = undefined, strategy = {}) {
    const source = objectArg(underlyingSource, 'ReadableStream'), how = strategyOf(strategy, 1), o = source ?? {}, what = 'UnderlyingSource';
    const size = o.autoAllocateChunkSize, allocate = size === undefined ? undefined : enforceRange(size, 'autoAllocateChunkSize');
    const cancel = method(o, 'cancel', what), pull = method(o, 'pull', what), start = method(o, 'start', what);
    let type = o.type;
    if (type !== undefined && (type = `${type}`) !== 'bytes') throw new TypeError(`Failed to read the 'type' property from 'UnderlyingSource': The provided value '${type}' is not a valid enum value of type ReadableStreamType.`);
    if (type && how.size !== undefined) throw new RangeError("Failed to construct 'ReadableStream': Cannot use size with a byte stream");
    const mark = how.mark(type ? 0 : 1), s = newReadable();
    if (type && allocate === 0) throw new TypeError("Failed to construct 'ReadableStream': autoAllocateChunkSize must be greater than 0");
    const run = pull ? () => invoke(pull, source, wrapController(c)) : nothing, drop = cancel ? (reason) => invoke(cancel, source, reason) : nothing;
    const c = type ? new ByteController(s, run, drop, mark, allocate) : new PlainController(s, run, drop, mark, how.measure);
    s.object = this; maps.readable.set(this, s);
    c.start(start ? () => apply(start, source, [wrapController(c)]) : () => undefined);
  }
  static from(asyncIterable) {
    need(arguments, 1, 'from', 'ReadableStream');
    return wrapReadable(readableFrom(asyncIterable));
  }
  get locked() { return isLocked(readableOf(this)); }
  cancel(reason = undefined) {
    return attempt(() => {
      const s = readableOf(this);
      if (isLocked(s)) throw new TypeError("Failed to execute 'cancel' on 'ReadableStream': Cannot cancel a locked stream");
      return cancelStream(s, reason);
    });
  }
  getReader(options = {}) {
    const s = readableOf(this);
    let mode = dictionary(options, 'ReadableStreamGetReaderOptions').mode;
    if (mode !== undefined && (mode = `${mode}`) !== 'byob') throw new TypeError(`Failed to execute 'getReader' on 'ReadableStream': Failed to read the 'mode' property from 'ReadableStreamGetReaderOptions': The provided value '${mode}' is not a valid enum value of type ReadableStreamReaderMode.`);
    const r = newReader(s, mode === 'byob');
    return mode ? wrap(r, maps.byobReader, r.stream.home.ByobReader) : wrap(r, maps.reader, r.stream.home.Reader);
  }
  pipeThrough(transform, options = {}) {
    const s = readableOf(this), fail = (why) => new TypeError(`Failed to execute 'pipeThrough' on 'ReadableStream': ${why}`);
    need(arguments, 1, 'pipeThrough', 'ReadableStream');
    const o = dictionary(transform, 'ReadableWritablePair'), { readable } = o;
    if (!isReadable(readable)) throw fail("Failed to read the 'readable' property from 'ReadableWritablePair': Failed to convert value to 'ReadableStream'.");
    const { writable } = o;
    if (!isWritable(writable)) throw fail("Failed to read the 'writable' property from 'ReadableWritablePair': Failed to convert value to 'WritableStream'.");
    const how = pipeOptions(options), to = writableOf(writable);
    if (isLocked(s)) throw fail('Cannot pipe a locked stream');
    if (to.writer) throw fail("parameter 1's 'writable' is locked");
    handled(pipe(s, to, ...how));
    return readable;
  }
  pipeTo(destination, options = {}) {
    const n = arguments;
    return attempt(() => {
      const s = readableOf(this), fail = (why) => new TypeError(`Failed to execute 'pipeTo' on 'ReadableStream': ${why}`);
      need(n, 1, 'pipeTo', 'ReadableStream');
      if (!isWritable(destination)) throw fail("parameter 1 is not of type 'WritableStream'.");
      const how = pipeOptions(options), to = writableOf(destination);
      if (isLocked(s)) throw fail('Cannot pipe a locked stream');
      if (to.writer) throw fail('Cannot pipe to a locked stream');
      return pipe(s, to, ...how);
    });
  }
  tee() { const s = readableOf(this); return tee(s).map((b) => { b.home = s.home; return wrapReadable(b); }); }
  values(options = {}) {
    const s = readableOf(this), preventCancel = !!dictionary(options, 'ReadableStreamIteratorOptions').preventCancel;
    const reader = newReader(s, false), it = create(iterators);
    maps.iterator.set(it, { reader, preventCancel, ongoing: null, finished: false });
    return it;
  }
}
/** The classes of the realm that a stream comes from. */
const home = {};
const wrapReadable = (s) => wrap(s, maps.readable, s.home.Stream), wrapWritable = (s) => wrap(s, maps.writable, WritableStream);
const wrapController = (c) => c.isBytes ? wrap(c, maps.bytes, ReadableByteStreamController) : wrap(c, maps.plain, ReadableStreamDefaultController);

/** A stream of what something iterable gives. */
function readableFrom(iterable) {
  const isObject = (v) => v !== null && (typeof v === 'object' || callable(v)), fail = (why) => new TypeError(`Failed to execute 'from' on 'ReadableStream': ${why}`);
  if (!isObject(iterable)) throw fail('The provided value is not an object.');
  let make = iterable[Symbol.asyncIterator], sync = false;
  if (make === undefined || make === null) { make = iterable[Symbol.iterator]; sync = true; }
  if (!callable(make)) throw fail('The provided value is not async iterable.');
  const it = apply(make, iterable, []);
  if (!isObject(it)) throw fail('The iterator is not an object.');
  const { next } = it, needObject = (v) => { if (!isObject(v)) throw new TypeError(`Iterator result ${N.describe(v)} is not an object`); return v; };
  const leave = () => { try { it.return?.(); } catch {} };
  // The values of a synchronous iterator can be promises.
  const settle = (r, closing) => {
    needObject(r);
    const done = !!r.done, { value } = r, stop = done || closing ? undefined : (e) => { leave(); throw e; };
    let p;
    try { p = resolvePromise(value); } catch (e) { stop?.(e); throw e; }
    return chain(p, (value) => ({ value, done }), stop);
  };
  const s = createReadable({
    mark: 0,
    pull() {
      let p;
      try { const r = apply(next, it, []); p = resolvedWith(sync ? settle(r) : r); } catch (e) { p = rejectedWith(e); }
      return chain(p, (r) => { if (needObject(r).done) s.controller.close(); else s.controller.enqueue(r.value); });
    },
    cancel(reason) {
      let p;
      try {
        const f = it.return;
        if (f === undefined || f === null) return nothing();
        const r = apply(f, it, [reason]);
        p = resolvedWith(sync ? settle(r, true) : r);
      } catch (e) { return rejectedWith(e); }
      return chain(p, (r) => { needObject(r); });
    },
  });
  return s;
}
const resolvePromise = Promise.resolve.bind(Promise);

const iterators = create(Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype)));
{
  const END = {};
  const step = (s) => {
    if (s.finished) return resolvedWith({ value: undefined, done: true });
    const p = pending(), { reader } = s;
    if (!reader.stream) reject(p, readerGone());
    else readInto(reader, {
      chunk(v) { resolve(p, v); },
      close() { releaseReader(reader); resolve(p, END); },
      error(e) { releaseReader(reader); reject(p, e); },
    });
    return chain(p, (value) => {
      s.ongoing = null;
      if (value === END) { s.finished = true; return { value: undefined, done: true }; }
      return { value, done: false };
    }, (e) => { s.ongoing = null; s.finished = true; throw e; });
  };
  const end = (s, value) => {
    if (s.finished) return resolvedWith({ value, done: true });
    s.finished = true;
    const { reader } = s;
    if (!reader.stream) return nothing();
    const p = s.preventCancel ? nothing() : cancelStream(reader.stream, value);
    releaseReader(reader);
    return p;
  };
  extend(iterators, {
    next() {
      return attempt(() => {
        const s = state(maps.iterator, this), f = () => step(s);
        return s.ongoing = s.ongoing ? chain(s.ongoing, f, f) : f();
      });
    },
    return(value) {
      return attempt(() => {
        const s = state(maps.iterator, this), f = () => end(s, value);
        s.ongoing = s.ongoing ? chain(s.ongoing, f, f) : f();
        return chain(s.ongoing, () => ({ value, done: true }));
      });
    },
  });
  defineProperty(iterators, Symbol.toStringTag, { value: 'ReadableStream AsyncIterator', configurable: true });
}
hide(ReadableStream.prototype, Symbol.asyncIterator, ReadableStream.prototype.values);
expose('ReadableStream', ReadableStream);

const hidden = () => { throw new TypeError('Illegal constructor'); };
const closedOf = (map, o) => attempt(() => state(map, o).closed);
const cancelReader = (map, o, reason) => attempt(() => { const r = state(map, o); return r.stream ? cancelStream(r.stream, reason) : rejectedWith(readerGone()); });
const readerFor = (o, stream, map, byob, name) => {
  if (!isReadable(stream)) throw new TypeError(`Failed to construct '${name}': parameter 1 is not of type 'ReadableStream'.`);
  const r = newReader(readableOf(stream), byob);
  r.object = o; map.set(o, r);
};
class ReadableStreamDefaultReader {
  constructor(stream) { readerFor(this, stream, maps.reader, false, 'ReadableStreamDefaultReader'); }
  get closed() { return closedOf(maps.reader, this); }
  cancel(reason = undefined) { return cancelReader(maps.reader, this, reason); }
  read() {
    return attempt(() => {
      const r = state(maps.reader, this);
      if (!r.stream) throw readerGone();
      const p = pending();
      readInto(r, new PromiseRequest(p));
      return p;
    });
  }
  releaseLock() { const r = state(maps.reader, this); if (r.stream) releaseReader(r); }
}
expose('ReadableStreamDefaultReader', ReadableStreamDefaultReader);
class ReadableStreamBYOBReader {
  constructor(stream) { readerFor(this, stream, maps.byobReader, true, 'ReadableStreamBYOBReader'); }
  get closed() { return closedOf(maps.byobReader, this); }
  cancel(reason = undefined) { return cancelReader(maps.byobReader, this, reason); }
  read(view, options = {}) {
    return attempt(() => {
      const r = state(maps.byobReader, this), where = "'read' on 'ReadableStreamBYOBReader'", fail = (why) => new TypeError(`Failed to execute ${where}: ${why}`);
      needView(view, where);
      let { min } = dictionary(options, 'ReadableStreamBYOBReaderReadOptions');
      min = min === undefined ? 1 : enforceRange(min, 'min');
      const [buffer, , bytes, length] = viewParts(view);
      if (isDetached(buffer)) throw fail("The view's buffer has been detached");
      if (bytes === 0) throw fail('This readable stream reader cannot be used to read as the view has byte length equal to 0');
      if (min === 0) throw fail('min must be greater than 0');
      if (min > length) throw new RangeError(`Failed to execute ${where}: min must not be greater than the length of the view`);
      if (!r.stream) throw readerGone();
      const p = pending();
      readView(r, view, min, new PromiseRequest(p));
      return p;
    });
  }
  releaseLock() { const r = state(maps.byobReader, this); if (r.stream) releaseReader(r); }
}
expose('ReadableStreamBYOBReader', ReadableStreamBYOBReader);
class ReadableStreamBYOBRequest {
  constructor() { hidden(); }
  get view() { return state(maps.request, this).view; }
  respond(bytesWritten) {
    const r = state(maps.request, this);
    need(arguments, 1, 'respond', 'ReadableStreamBYOBRequest');
    const n = enforceRange(bytesWritten, 'bytesWritten');
    if (!r.controller) throw new TypeError('This BYOB request has been invalidated');
    if (isDetached(typed[0](r.view))) throw new TypeError("The BYOB request's buffer has been detached");
    r.controller.respond(n);
  }
  respondWithNewView(view) {
    const r = state(maps.request, this);
    need(arguments, 1, 'respondWithNewView', 'ReadableStreamBYOBRequest');
    needView(view, "'respondWithNewView' on 'ReadableStreamBYOBRequest'");
    if (!r.controller) throw new TypeError('This BYOB request has been invalidated');
    if (isDetached(viewParts(view)[0])) throw new TypeError("The view's buffer has been detached");
    r.controller.respondWith(view);
  }
}
expose('ReadableStreamBYOBRequest', ReadableStreamBYOBRequest);
/** Refuses to add to a stream, or to close it, when that is over. */
const needOpen = (c, what, name) => {
  if (c.canClose()) return c;
  const why = c.stream.state === 'errored' ? 'The stream is errored' : what === 'close' ? 'Cannot close a readable stream that has already been requested to be closed' : 'Cannot enqueue a chunk into a closed readable stream';
  throw new TypeError(`Failed to execute '${what}' on '${name}': ${why}`);
};
class ReadableStreamDefaultController {
  constructor() { hidden(); }
  get desiredSize() { return state(maps.plain, this).room(); }
  close() { needOpen(state(maps.plain, this), 'close', 'ReadableStreamDefaultController').close(); }
  enqueue(chunk = undefined) { needOpen(state(maps.plain, this), 'enqueue', 'ReadableStreamDefaultController').enqueue(chunk); }
  error(e = undefined) { state(maps.plain, this).fail(e); }
}
expose('ReadableStreamDefaultController', ReadableStreamDefaultController);
class ReadableByteStreamController {
  constructor() { hidden(); }
  get byobRequest() { const r = state(maps.bytes, this).byobRequest(); return r && wrap(r, maps.request, ReadableStreamBYOBRequest); }
  get desiredSize() { return state(maps.bytes, this).room(); }
  close() { needOpen(state(maps.bytes, this), 'close', 'ReadableByteStreamController').close(); }
  enqueue(chunk) {
    const c = state(maps.bytes, this), where = "'enqueue' on 'ReadableByteStreamController'";
    need(arguments, 1, 'enqueue', 'ReadableByteStreamController');
    if (viewParts(needView(chunk, where))[2] === 0) throw new TypeError(`Failed to execute ${where}: chunk is empty`);
    needOpen(c, 'enqueue', 'ReadableByteStreamController').enqueue(chunk);
  }
  error(e = undefined) { state(maps.bytes, this).fail(e); }
}
expose('ReadableByteStreamController', ReadableByteStreamController);

// ---- writable streams

const CLOSE = {};
const newWritable = () => ({ object: null, state: 'writable', error: undefined, writer: null, controller: null, writing: null, closing: null, closeRequest: null, aborting: null, writes: [], full: false });
const closeQueued = (s) => s.closeRequest !== null || s.closing !== null;

function abortStream(s, reason) {
  if (s.state === 'closed' || s.state === 'errored') return nothing();
  s.controller.signalAbort(reason);
  // Listeners of the signal may have changed everything.
  if (s.state === 'closed' || s.state === 'errored') return nothing();
  if (s.aborting) return s.aborting.promise;
  const erroring = s.state === 'erroring', promise = pending();
  s.aborting = { promise, reason: erroring ? undefined : reason, erroring };
  if (!erroring) startErroring(s, reason);
  return promise;
}
function closeWritable(s) {
  if (s.state === 'closed' || s.state === 'errored') return rejectedWith(new TypeError(`Cannot close a ${s.state} writable stream`));
  const p = s.closeRequest = pending();
  if (s.writer && s.full && s.state === 'writable') resolve(s.writer.ready);
  enqueueSized(s.controller, CLOSE, 0);
  s.controller.advance();
  return p;
}
/** Rejects a promise of a writer, or a new one if it has settled. */
function refuse(w, which, e) { if (!isPending(w[which])) w[which] = pending(); reject(w[which], e); handled(w[which]); }
function startErroring(s, reason) {
  s.state = 'erroring'; s.error = reason;
  if (s.writer) refuse(s.writer, 'ready', reason);
  if (!s.writing && !s.closing && s.controller.started) finishErroring(s);
}
function finishErroring(s) {
  s.state = 'errored';
  resetQueue(s.controller);
  for (const w of s.writes.splice(0)) reject(w, s.error);
  const a = s.aborting;
  if (!a) return rejectClosing(s);
  s.aborting = null;
  if (a.erroring) { reject(a.promise, s.error); return rejectClosing(s); }
  const p = s.controller.abort(a.reason);
  s.controller.clear();
  react(p, () => { resolve(a.promise); rejectClosing(s); }, (e) => { reject(a.promise, e); rejectClosing(s); });
}
function rejectClosing(s) {
  if (s.closeRequest) { reject(s.closeRequest, s.error); s.closeRequest = null; }
  if (s.writer) { reject(s.writer.closed, s.error); handled(s.writer.closed); }
}
const failed = (s, e) => { if (s.state === 'writable') startErroring(s, e); else finishErroring(s); };
function setFull(s, full) {
  if (s.writer && full !== s.full) if (full) s.writer.ready = pending(); else resolve(s.writer.ready);
  s.full = full;
}

class SinkController {
  object = null; queue = []; total = 0; started = false; signal = null; aborted = null;
  constructor(s, { write = nothing, close = nothing, abort = nothing, mark = 1, measure = () => 1 }) {
    this.stream = s; s.controller = this;
    this.write = write; this.close = close; this.abort = abort; this.mark = mark; this.measure = measure;
  }
  start(f) {
    const s = this.stream;
    setFull(s, this.room() <= 0);
    react(resolvedWith(f()), () => { this.started = true; this.advance(); }, (e) => { this.started = true; failed(s, e); });
  }
  room() { return this.mark - this.total; }
  clear() { this.write = this.close = this.abort = this.measure = undefined; }
  signalAbort(reason) {
    if (this.aborted) return;
    this.aborted = [reason];
    if (this.signal) abortSignal(this.signal, reason);
  }
  size(chunk) {
    if (!this.measure) return 1;
    try { return this.measure(chunk); } catch (e) { this.failIfNeeded(e); return 1; }
  }
  push(chunk, size) {
    const s = this.stream;
    try { enqueueSized(this, chunk, size); } catch (e) { return this.failIfNeeded(e); }
    if (!closeQueued(s) && s.state === 'writable') setFull(s, this.room() <= 0);
    this.advance();
  }
  failIfNeeded(e) { if (this.stream.state === 'writable') { this.clear(); startErroring(this.stream, e); } }
  advance() {
    const s = this.stream;
    if (!this.started || s.writing) return;
    if (s.state === 'erroring') return finishErroring(s);
    if (!this.queue.length) return;
    const { value } = this.queue[0];
    if (value === CLOSE) this.processClose(); else this.processWrite(value);
  }
  processClose() {
    const s = this.stream, p = s.closing = s.closeRequest;
    s.closeRequest = null;
    dequeue(this);
    const done = this.close();
    this.clear();
    react(done, () => {
      resolve(p); s.closing = null;
      if (s.state === 'erroring') { s.error = undefined; if (s.aborting) { resolve(s.aborting.promise); s.aborting = null; } }
      s.state = 'closed';
      if (s.writer) resolve(s.writer.closed);
    }, (e) => {
      reject(p, e); s.closing = null;
      if (s.aborting) { reject(s.aborting.promise, e); s.aborting = null; }
      failed(s, e);
    });
  }
  processWrite(chunk) {
    const s = this.stream, p = s.writing = s.writes.shift();
    react(this.write(chunk), () => {
      resolve(p); s.writing = null;
      dequeue(this);
      if (!closeQueued(s) && s.state === 'writable') setFull(s, this.room() <= 0);
      this.advance();
    }, (e) => {
      if (s.state === 'writable') this.clear();
      reject(p, e); s.writing = null;
      failed(s, e);
    });
  }
}
/** A stream for the engine's own use. */
function createWritable(how, start = () => undefined) {
  const s = newWritable();
  new SinkController(s, plain(how)).start(start);
  return s;
}

function newWriter(s) {
  if (s.writer) throw new TypeError("Failed to construct 'WritableStreamDefaultWriter': Cannot create writer when WritableStream is locked");
  const w = s.writer = { object: null, stream: s, ready: null, closed: null };
  if (s.state === 'writable') { w.ready = !closeQueued(s) && s.full ? pending() : nothing(); w.closed = pending(); }
  else if (s.state === 'erroring') { w.ready = quietly(s.error); w.closed = pending(); }
  else if (s.state === 'closed') { w.ready = nothing(); w.closed = nothing(); }
  else { w.ready = quietly(s.error); w.closed = quietly(s.error); }
  return w;
}
function releaseWriter(w) {
  const e = writerGone();
  refuse(w, 'ready', e); refuse(w, 'closed', e);
  w.stream.writer = null; w.stream = null;
}
function writeChunk(w, chunk) {
  const s = w.stream, size = s.controller.size(chunk);
  // Measuring may have called a script.
  if (s !== w.stream) return rejectedWith(writerGone());
  if (s.state === 'errored') return rejectedWith(s.error);
  if (closeQueued(s) || s.state === 'closed') return rejectedWith(new TypeError('Cannot write to a writable stream that is closing or closed'));
  if (s.state === 'erroring') return rejectedWith(s.error);
  const p = pending();
  s.writes.push(p);
  s.controller.push(chunk, size);
  return p;
}
function closeWriterQuietly(w) {
  const s = w.stream;
  if (closeQueued(s) || s.state === 'closed') return nothing();
  return s.state === 'errored' ? rejectedWith(s.error) : closeWritable(s);
}
const closeOnce = (s) => { if (closeQueued(s)) throw new TypeError('Cannot close an already-closing writable stream'); return closeWritable(s); };

class WritableStream {
  constructor(underlyingSink = undefined, strategy = {}) {
    const sink = objectArg(underlyingSink, 'WritableStream'), how = strategyOf(strategy, 1), o = sink ?? {}, what = 'UnderlyingSink';
    const abort = method(o, 'abort', what), close = method(o, 'close', what), start = method(o, 'start', what), { type } = o, write = method(o, 'write', what);
    if (type !== undefined) throw new RangeError("Failed to construct 'WritableStream': Invalid type is specified");
    const mark = how.mark(), s = newWritable();
    const c = new SinkController(s, {
      mark, measure: how.measure,
      write: write && ((chunk) => invoke(write, sink, chunk, wrapSink(c))), close: close && (() => invoke(close, sink)), abort: abort && ((reason) => invoke(abort, sink, reason)),
    });
    s.object = this; maps.writable.set(this, s);
    c.start(start ? () => apply(start, sink, [wrapSink(c)]) : () => undefined);
  }
  get locked() { return writableOf(this).writer !== null; }
  abort(reason = undefined) {
    return attempt(() => {
      const s = writableOf(this);
      if (s.writer) throw new TypeError("Failed to execute 'abort' on 'WritableStream': Cannot abort a locked stream");
      return abortStream(s, reason);
    });
  }
  close() {
    return attempt(() => {
      const s = writableOf(this);
      if (s.writer) throw new TypeError("Failed to execute 'close' on 'WritableStream': Cannot close a locked stream");
      return closeOnce(s);
    });
  }
  getWriter() { return wrap(newWriter(writableOf(this)), maps.writer, WritableStreamDefaultWriter); }
}
expose('WritableStream', WritableStream);
const wrapSink = (c) => wrap(c, maps.sink, WritableStreamDefaultController);
const writerOf = (o) => state(maps.writer, o);
const written = (o) => { const w = writerOf(o); if (!w.stream) throw writerGone(); return w; };
class WritableStreamDefaultWriter {
  constructor(stream) {
    if (!isWritable(stream)) throw new TypeError("Failed to construct 'WritableStreamDefaultWriter': parameter 1 is not of type 'WritableStream'.");
    const w = newWriter(writableOf(stream));
    w.object = this; maps.writer.set(this, w);
  }
  get closed() { return attempt(() => writerOf(this).closed); }
  get desiredSize() {
    const s = written(this).stream;
    return s.state === 'errored' || s.state === 'erroring' ? null : s.state === 'closed' ? 0 : s.controller.room();
  }
  get ready() { return attempt(() => writerOf(this).ready); }
  abort(reason = undefined) { return attempt(() => abortStream(written(this).stream, reason)); }
  close() { return attempt(() => closeOnce(written(this).stream)); }
  releaseLock() { const w = writerOf(this); if (w.stream) releaseWriter(w); }
  write(chunk = undefined) { return attempt(() => writeChunk(written(this), chunk)); }
}
expose('WritableStreamDefaultWriter', WritableStreamDefaultWriter);
class WritableStreamDefaultController {
  constructor() { hidden(); }
  get signal() {
    const c = state(maps.sink, this);
    if (!c.signal) { c.signal = new AbortSignal(SECRET); if (c.aborted) abortSignal(c.signal, c.aborted[0]); }
    return c.signal;
  }
  error(e = undefined) { state(maps.sink, this).failIfNeeded(e); }
}
expose('WritableStreamDefaultController', WritableStreamDefaultController);

// ---- transform streams

/** Both ends of a transform stream. */
class Transform {
  object = null; full = true; change = pending(); finish = null;
  constructor({ transform, flush = nothing, cancel = nothing, start = () => undefined, writable = { mark: 1 }, readable = { mark: 0 } }) {
    const c = this.controller = { object: null, transform, flush, cancel, stream: this };
    c.transform ??= (chunk) => { try { this.enqueue(chunk); return nothing(); } catch (e) { return rejectedWith(e); } };
    const started = pending(), begin = () => started;
    this.writable = createWritable({ ...writable, write: (chunk) => this.write(chunk), close: () => this.flush(), abort: (reason) => this.abort(reason) }, begin);
    this.readable = createReadable({ ...readable, start: begin, pull: () => { this.setFull(false); return this.change; }, cancel: (reason) => this.cancel(reason) });
    resolve(started, start(c));
  }
  setFull(full) { resolve(this.change); this.change = pending(); this.full = full; }
  clear() { const c = this.controller; c.transform = c.flush = c.cancel = undefined; }
  fail(e) { this.readable.controller.fail(e); this.failWritable(e); }
  failWritable(e) { this.clear(); this.unblock(e); }
  unblock(e) { this.writable.controller.failIfNeeded(e); if (this.full) this.setFull(false); }
  enqueue(chunk) {
    const r = needOpen(this.readable.controller, 'enqueue', 'TransformStreamDefaultController');
    try { r.enqueue(chunk); } catch (e) { this.failWritable(e); throw this.readable.error; }
    if (!r.shouldPull() !== this.full) this.setFull(true);
  }
  terminate() { this.readable.controller.close(); this.failWritable(new TypeError('The transform stream has been terminated')); }
  perform(chunk) { return chain(this.controller.transform(chunk), undefined, (e) => { this.fail(e); throw e; }); }
  write(chunk) {
    if (!this.full) return this.perform(chunk);
    return chain(this.change, () => { if (this.writable.state === 'erroring') throw this.writable.error; return this.perform(chunk); });
  }
  /** Runs `f`, only once. Then the other end is told how it went. */
  end(f, other, good, bad) {
    if (this.finish) return this.finish;
    const done = this.finish = pending(), p = f();
    this.clear();
    react(p, () => { if (other.state === 'errored') reject(done, other.error); else { good(); resolve(done); } }, (e) => { bad(e); reject(done, e); });
    return done;
  }
  abort(reason) { const r = this.readable; return this.end(() => this.controller.cancel(reason), r, () => r.controller.fail(reason), (e) => r.controller.fail(e)); }
  flush() { const r = this.readable; return this.end(() => this.controller.flush(), r, () => r.controller.close(), (e) => r.controller.fail(e)); }
  cancel(reason) { return this.end(() => this.controller.cancel(reason), this.writable, () => this.unblock(reason), (e) => this.unblock(e)); }
}
const wrapTransform = (t) => wrap(t, maps.transform, TransformStream);
const transformOf = (o) => state(maps.transform, o);
class TransformStream {
  constructor(transformer = undefined, writableStrategy = {}, readableStrategy = {}) {
    const own = objectArg(transformer, 'TransformStream'), w = strategyOf(writableStrategy, 1), r = strategyOf(readableStrategy, 0), o = own ?? {}, what = 'Transformer';
    const cancel = method(o, 'cancel', what), flush = method(o, 'flush', what), { readableType } = o;
    const start = method(o, 'start', what), transform = method(o, 'transform', what), { writableType } = o;
    if (readableType !== undefined) throw new RangeError("Failed to construct 'TransformStream': Invalid readableType is specified");
    if (writableType !== undefined) throw new RangeError("Failed to construct 'TransformStream': Invalid writableType is specified");
    const readable = { mark: r.mark(), measure: r.measure }, writable = { mark: w.mark(), measure: w.measure };
    let c;
    const see = () => wrap(c, maps.changer, TransformStreamDefaultController);
    const t = new Transform({
      readable, writable,
      transform: transform && ((chunk) => invoke(transform, own, chunk, see())), flush: flush && (() => invoke(flush, own, see())), cancel: cancel && ((reason) => invoke(cancel, own, reason)),
      start: (made) => { c = made; if (start) return apply(start, own, [see()]); },
    });
    t.object = this; maps.transform.set(this, t);
  }
  get readable() { return wrapReadable(transformOf(this).readable); }
  get writable() { return wrapWritable(transformOf(this).writable); }
}
expose('TransformStream', TransformStream);
class TransformStreamDefaultController {
  constructor() { hidden(); }
  get desiredSize() { return state(maps.changer, this).stream.readable.controller.room(); }
  enqueue(chunk = undefined) { state(maps.changer, this).stream.enqueue(chunk); }
  error(reason = undefined) { state(maps.changer, this).stream.fail(reason); }
  terminate() { state(maps.changer, this).stream.terminate(); }
}
expose('TransformStreamDefaultController', TransformStreamDefaultController);

// ---- queuing strategies

const markOf = (init, name, n) => {
  if (n < 1) throw new TypeError(`Failed to construct '${name}': 1 argument required, but only 0 present.`);
  const m = dictionary(init, 'QueuingStrategyInit').highWaterMark;
  if (m === undefined) throw new TypeError(`Failed to construct '${name}': Failed to read the 'highWaterMark' property from 'QueuingStrategyInit': Required member is undefined.`);
  return +m;
};
// Every object has the same function.
const countSize = { size: () => 1 }.size, byteSize = { size: (chunk) => chunk.byteLength }.size;
class CountQueuingStrategy {
  #mark;
  constructor(init) { this.#mark = markOf(init, 'CountQueuingStrategy', arguments.length); }
  get highWaterMark() { return this.#mark; }
  get size() { this.#mark; return countSize; }
}
expose('CountQueuingStrategy', CountQueuingStrategy);
class ByteLengthQueuingStrategy {
  #mark;
  constructor(init) { this.#mark = markOf(init, 'ByteLengthQueuingStrategy', arguments.length); }
  get highWaterMark() { return this.#mark; }
  get size() { this.#mark; return byteSize; }
}
expose('ByteLengthQueuingStrategy', ByteLengthQueuingStrategy);

// ---- text and compression

/** A transform whose steps are plain functions. */
const simple = (transform, flush) => {
  const run = (f) => (x) => { try { f(x); return nothing(); } catch (e) { return rejectedWith(e); } };
  return new Transform({ transform: run(transform), flush: run(flush) });
};
class TextEncoderStream {
  #t;
  constructor() {
    let high = '';
    const t = this.#t = simple((chunk) => {
      let s = high + `${chunk}`;
      const last = s.charCodeAt(s.length - 1);
      // The other half of the pair may come with the next chunk.
      high = last >= 0xd800 && last < 0xdc00 ? s[s.length - 1] : '';
      if (high) s = s.slice(0, -1);
      if (s) t.enqueue(encodeText(s));
    }, () => { if (high) t.enqueue(encodeText('\ufffd')); });
  }
  get encoding() { this.#t; return 'utf-8'; }
  get readable() { return wrapReadable(this.#t.readable); }
  get writable() { return wrapWritable(this.#t.writable); }
}
expose('TextEncoderStream', TextEncoderStream);
/** Whether something is a buffer or view whose bytes nobody shares. */
const isSource = (v) => { const kind = N.kind(v); return kind === 'view' ? isBuffer(viewParts(v)[0]) : kind === 'buffer' && isBuffer(v); };
const notSource = () => new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
const { decode } = TextDecoder.prototype;
class TextDecoderStream {
  #t; #d;
  constructor(label = 'utf-8', options = {}) {
    const d = this.#d = new TextDecoder(label, dictionary(options, 'TextDecoderOptions'));
    const t = this.#t = simple((chunk) => {
      if (!isView(chunk) && N.kind(chunk) !== 'buffer') throw notSource();
      const s = apply(decode, d, [chunk, { stream: true }]);
      if (s) t.enqueue(s);
    }, () => { const s = apply(decode, d, []); if (s) t.enqueue(s); });
  }
  get encoding() { return this.#d.encoding; } get fatal() { return this.#d.fatal; } get ignoreBOM() { return this.#d.ignoreBOM; }
  get readable() { return wrapReadable(this.#t.readable); }
  get writable() { return wrapWritable(this.#t.writable); }
}
expose('TextDecoderStream', TextDecoderStream);

/** A transform that packs or unpacks. */
function coder(name, format, packs, n) {
  if (n < 1) throw new TypeError(`Failed to construct '${name}': 1 argument required, but only 0 present.`);
  format = `${format}`;
  if (!['deflate', 'deflate-raw', 'gzip', 'brotli'].includes(format)) throw new TypeError(`Failed to construct '${name}': Unsupported compression format: '${format}'`);
  const c = N.newCoder(format, packs);
  const step = (bytes) => {
    const [out, ok] = N.code(c, bytes);
    for (const b of out) t.enqueue(new Uint8Array(b));
    if (!ok) throw new TypeError(bytes ? 'The compressed data was not valid.' : 'Compressed input was truncated.');
  };
  const t = simple((chunk) => { if (!isSource(chunk)) throw notSource(); step(chunk); }, () => step(null));
  return t;
}
class CompressionStream {
  #t;
  constructor(format) { this.#t = coder('CompressionStream', format, true, arguments.length); }
  get readable() { return wrapReadable(this.#t.readable); }
  get writable() { return wrapWritable(this.#t.writable); }
}
expose('CompressionStream', CompressionStream);
class DecompressionStream {
  #t;
  constructor(format) { this.#t = coder('DecompressionStream', format, false, arguments.length); }
  get readable() { return wrapReadable(this.#t.readable); }
  get writable() { return wrapWritable(this.#t.writable); }
}
expose('DecompressionStream', DecompressionStream);

// ---- for the rest of the platform

/** A stream of known bytes, which comes in pieces if there are many. */
function bytesStream(bytes, piece = 65536) {
  let at = 0;
  const s = createBytes({
    pull() {
      s.controller.enqueue(bytes.slice(at, at += piece));
      if (at >= bytes.length) s.controller.close();
      return nothing();
    },
  });
  if (!bytes.length) s.controller.close();
  return s;
}
/** Calls back with each chunk of a stream that should give bytes. */
function readEach(s, { chunk, close, error }) {
  const reader = newReader(s, false);
  const next = () => readInto(reader, {
    chunk(v) {
      if (!isView(v) || typeOf(v) !== 'Uint8Array') return error(new TypeError('Received a chunk that is not of type Uint8Array'));
      chunk(v);
      react(nothing(), next);
    },
    close, error,
  });
  next();
}
/** Reads all of a stream. Calls back with the bytes, or with an error. */
function readAll(s, good, bad) {
  const all = [];
  readEach(s, { chunk(v) { all.push(cloneBytes(v)); }, close() { good(join(all)); }, error: bad });
}
extend(home, { Stream: ReadableStream, Reader: ReadableStreamDefaultReader, ByobReader: ReadableStreamBYOBReader });
return {
  maps, pending, resolve, reject, chain, react, handled, nothing, resolvedWith, rejectedWith, isReadable, isWritable, readableOf, writableOf, transformOf, wrapReadable, wrapWritable, wrapTransform, isLocked,
  createReadable, createBytes, createWritable, newReadable, newWritable, newReader, simple, bytesStream, readAll, readEach, tee, pipe, cancelStream, Transform, isTransform: (v) => maps.transform.has(v),
  classes: { ReadableStream, WritableStream, TransformStream },
};
})();
const bytesStream = (bytes) => streams.wrapReadable(streams.bytesStream(bytes));
