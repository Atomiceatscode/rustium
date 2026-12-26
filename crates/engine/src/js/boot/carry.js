(function (N, global, T) {
'use strict';
// WebTransport (https://w3c.github.io/webtransport/).
const { Object, Reflect, Map, Set, TypeError, RangeError, Promise, Number, Date, Math, URL, ArrayBuffer, Uint8Array, error, sequence, usv, Headers, newHeaders, headerList, streams, QuotaExceededError, copies } = T;
const { read, REQUIRED, any, str, flag, uint, orNull, among, shapes } = T.makers();
const out = {}, promise = () => { const p = {}; p.promise = new Promise((yes, no) => { p.yes = yes; p.no = no; }); return p; };

/** A copy of the bytes that somebody hands over. */
const bytesOf = (v) => {
  const kind = N.kind(v), b = kind === 'view' ? v.buffer : v;
  if (kind !== 'buffer' && kind !== 'view') throw new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
  if (!(b instanceof ArrayBuffer) || b.resizable) throw new TypeError('The provided buffer must be neither shared nor resizable.');
  return kind === 'view' ? new Uint8Array(new Uint8Array(b, v.byteOffset, v.byteLength)) : new Uint8Array(b.slice(0));
};
const short = (v) => { v = Number(v); const n = Math.trunc(v); if (v !== v || !(n >= 0 && n <= 65535)) throw new TypeError("Value is outside the 'unsigned short' value range."); return n + 0; };
const long = (v) => { v = Number(v); if (v !== v || Math.abs(v) === Infinity) return 0; return Number(global.BigInt.asIntN(64, global.BigInt(Math.trunc(v)))); };

const { WebTransportError } = shapes('WebTransportError : DOMException | new(0 source streamErrorCode', { WebTransportError: {
  new(message = '', init = undefined) {
    const o = read(init, 'WebTransportErrorOptions', [['source', among(['stream', 'session'], 'WebTransportErrorSource'), 'stream'], ['streamErrorCode', orNull((v) => { v = Number(v); return v !== v ? 0 : Math.max(0, Math.min(4294967295, roundEven(v))); }), null]]);
    return { message: `${message}`, ...o };
  },
  up: (s) => [s.message, 'WebTransportError'],
} });
function roundEven(v) { const f = Math.floor(v), d = v - f; return d < 0.5 || d === 0.5 && f % 2 === 0 ? f : f + 1; }
copies('WebTransportError', (v) => WebTransportError.is(v), (v, put) => { const s = WebTransportError.of(v); put(v.message); put(s.source); put(s.streamErrorCode); }, (get) => WebTransportError({ message: get(), source: get(), streamErrorCode: get() }), true);
const failure = (message, source = 'session', streamErrorCode = null) => WebTransportError({ message, source, streamErrorCode });
const codeOf = (e) => WebTransportError.is(e) ? WebTransportError.of(e).streamErrorCode ?? 0 : 0;
const isOver = (t) => t.state === 'closed' || t.state === 'failed';
const late = () => error('InvalidStateError', 'The WebTransport session is not open.');
const closeBytes = (c) => { try { c.close(); c.byobRequest?.respond(0); } catch {} };

// ---- what is received ----------------------------------------------------

/** A stream of bytes from the server. */
const receiver = (t, n) => {
  const r = { t, n, parts: [], ends: false, wait: null, received: 0, read: 0 };
  r.give = () => {
    if (!r.wait) return;
    const { c } = r;
    if (r.parts.length) {
      const part = r.parts[0], view = c.byobRequest?.view;
      let size = part.length;
      if (view) {
        size = Math.min(size, view.byteLength);
        new Uint8Array(view.buffer, view.byteOffset, size).set(part.subarray(0, size));
      }
      if (size < part.length) r.parts[0] = part.subarray(size); else r.parts.shift();
      r.read += size;
      N.carrierDo(t.id, 'want', n, size);
      const { yes } = r.wait;
      r.wait = null;
      if (view) c.byobRequest.respond(size); else c.enqueue(part);
      yes();
    }
    end();
  };
  const end = () => { if (r.ends && !r.parts.length && !r.over) { r.over = true; t.receives.delete(n); closeBytes(r.c); r.wait?.yes(); } };
  r.data = (b, ends) => {
    if (r.over) return;
    if (b.byteLength) { r.received += b.byteLength; r.parts.push(new Uint8Array(b)); }
    r.ends ||= ends;
    if (r.parts.length) r.give(); else end();
  };
  r.fail = (e) => { if (r.over) return; r.over = true; r.parts = []; t.receives.delete(n); r.c.error(e); r.wait?.no(e); };
  t.receives.set(n, r);
  return WebTransportReceiveStream(r);
};
const { WebTransportReceiveStream } = shapes('WebTransportReceiveStream : ReadableStream | getStats{', { WebTransportReceiveStream: {
  up: (r) => [{
    type: 'bytes',
    start(c) { r.c = c; },
    pull() { const p = r.wait = promise(); streams.handled(p.promise); r.give(); return p.promise; },
    cancel(e) { r.over = true; r.parts = []; r.t.receives.delete(r.n); if (!isOver(r.t)) N.carrierDo(r.t.id, 'stop', r.n, codeOf(e)); },
  }, { highWaterMark: 0 }],
  getStats: (r) => ({ bytesReceived: r.received, bytesRead: r.read }),
} });

// ---- what is sent --------------------------------------------------------

const statsOf = (list) => list.reduce((a, s) => ({ bytesWritten: a.bytesWritten + s.written, bytesSent: a.bytesSent + s.sent, bytesAcknowledged: a.bytesAcknowledged + (s.done ? s.sent : 0) }), { bytesWritten: 0, bytesSent: 0, bytesAcknowledged: 0 });
const { WebTransportSendGroup } = shapes('WebTransportSendGroup | getStats{', { WebTransportSendGroup: { getStats: (g) => statsOf([...g.list]) } });
const groupIn = (v) => { if (!WebTransportSendGroup.is(v)) throw new TypeError("Failed to convert value to 'WebTransportSendGroup'."); return v; };
const setGroup = (v, s) => {
  v = v === null || v === undefined ? null : groupIn(v);
  if (v && WebTransportSendGroup.of(v).t !== s.t) throw error('InvalidStateError', "Failed to set the 'sendGroup' property: The group belongs to another session.");
  if (v) WebTransportSendGroup.of(v).list.add(s);
  s.sendGroup = v;
};
const SEND = [['sendGroup', orNull(groupIn), null], ['sendOrder', long, 0]];
const sendOptions = (t, o, what, more = []) => {
  o = read(o, what, [...SEND, ...more]);
  if (o.sendGroup && WebTransportSendGroup.of(o.sendGroup).t !== t) throw new TypeError('The sendGroup belongs to another session.');
  return o;
};
/** A stream of bytes to the server. */
const sender = (t, n, { sendGroup, sendOrder }) => {
  const s = { t, n, sendGroup: null, sendOrder, written: 0, sent: 0, sizes: [], wait: null, closing: false, done: false };
  s.fail = (e) => { if (s.over) return; s.over = true; t.sends.delete(n); const w = s.wait; s.wait = null; w?.no(e); s.c.error(e); };
  s.wrote = () => { s.sent += s.sizes.shift() ?? 0; if (!s.closing) { const w = s.wait; s.wait = null; w?.yes(); } };
  s.finish = () => { if (s.over) return; s.over = s.done = true; t.sends.delete(n); const w = s.wait; s.wait = null; w?.yes(); };
  const stream = WebTransportSendStream(s);
  if (sendGroup) setGroup(sendGroup, s);
  t.sends.set(n, s);
  return stream;
};
const { WebTransportSendStream } = shapes('WebTransportSendStream : WritableStream | sendGroup= sendOrder= getStats{', { WebTransportSendStream: {
  up: (s) => [{
    start(c) {
      s.c = c;
      c.signal.addEventListener('abort', () => {
        if (s.over) return;
        const e = c.signal.reason, w = s.wait;
        s.over = true; s.wait = null;
        s.t.sends.delete(s.n);
        if (!isOver(s.t)) N.carrierDo(s.t.id, 'reset', s.n, codeOf(e));
        w?.no(e);
      });
    },
    write(chunk) {
      const b = bytesOf(chunk);
      if (b.length === 0) throw new TypeError('There is nothing to write.');
      s.written += b.length; s.sizes.push(b.length);
      s.wait = promise();
      const p = s.wait.promise;
      N.carrierDo(s.t.id, 'write', s.n, b, false);
      return p;
    },
    close() { s.closing = true; s.wait = promise(); const p = s.wait.promise; N.carrierDo(s.t.id, 'write', s.n, null, true); return p; },
  }],
  'sendGroup=': setGroup,
  'sendOrder='(v, s) { v = long(v); if (!s.over) N.carrierDo(s.t.id, 'order', s.n, v); return v; },
  getStats: (s) => statsOf([s]),
} });
const { WebTransportBidirectionalStream } = shapes('WebTransportBidirectionalStream | readable writable');

// ---- datagrams -----------------------------------------------------------

/** What datagrams may wait on their way out, whatever their number. */
const MOST_WAITING = 1 << 20;
const isFull = (w) => w.sizes.length >= w.t.datagrams.outMost || w.bytes > MOST_WAITING;
const { WebTransportDatagramsWritable } = shapes('WebTransportDatagramsWritable : WritableStream | sendGroup= sendOrder=', { WebTransportDatagramsWritable: {
  up: (w) => [{
    start(c) { w.c = c; },
    write(chunk) {
      const b = bytesOf(chunk), d = w.t.datagrams;
      if (b.length === 0) throw new TypeError('There is nothing to write.');
      if (isOver(w.t) || w.t.state === 'connected' && b.length > d.maxDatagramSize) return;
      w.sizes.push(b.length); w.bytes += b.length;
      d.going.push(w);
      if (isFull(w)) w.wait ??= promise();
      const p = w.wait?.promise;
      N.carrierDo(w.t.id, 'datagram', b, d.outgoingMaxAge);
      return p;
    },
  }],
  'sendGroup=': setGroup, 'sendOrder=': long,
} });
const createWritable = (t, options) => {
  const o = sendOptions(t, options, 'WebTransportSendOptions');
  if (isOver(t)) throw error('InvalidStateError', "Failed to execute 'createWritable' on 'WebTransportDatagramDuplexStream': The session is closed.");
  const w = { t, sendGroup: null, sendOrder: o.sendOrder, sizes: [], bytes: 0, wait: null, written: 0, sent: 0 }, stream = WebTransportDatagramsWritable(w);
  w.sendGroup = o.sendGroup;
  t.datagrams.writables.add(w);
  return stream;
};
const goes = (w) => { if (w.wait && !isFull(w)) { const p = w.wait; w.wait = null; p.yes(); } };
/** Hands a datagram to somebody who waits for one. */
const giveDatagram = (d) => {
  const now = Date.now(), age = d.incomingMaxAge ?? 60000;
  while (d.queue.length > d.inMost || d.queue.length && now - d.queue[0].at > age) d.queue.shift();
  if (!d.wait || !d.queue.length) return;
  const { b } = d.queue[0], w = d.wait, view = d.bytes ? d.c.byobRequest?.view : null;
  d.wait = null;
  if (view && view.byteLength < b.length) { const e = new RangeError('The datagram is larger than the buffer.'); w.no(e); return; }
  d.queue.shift();
  if (view) { new Uint8Array(view.buffer, view.byteOffset, b.length).set(b); d.c.byobRequest.respond(b.length); } else d.c.enqueue(b);
  w.yes();
};
const age = () => (v) => {
  v = v === null || v === undefined ? null : Number(v);
  if (v !== null && !(v >= 0)) throw new RangeError('The age must not be negative.');
  return v === 0 ? null : v;
};
const count = (key) => (v, d) => { d[key] = Math.max(1, uint(v)); for (const w of d.writables) goes(w); };
const { WebTransportDatagramDuplexStream } = shapes(`WebTransportDatagramDuplexStream | createWritable( readable writable maxDatagramSize incomingMaxAge= outgoingMaxAge= incomingMaxBufferedDatagrams= outgoingMaxBufferedDatagrams= incomingHighWaterMark= outgoingHighWaterMark=`, { WebTransportDatagramDuplexStream: {
  createWritable: (d, options) => createWritable(d.t, options),
  writable: (d) => d.writable ??= createWritable(d.t),
  'incomingMaxAge=': age(), 'outgoingMaxAge=': age(),
  incomingMaxBufferedDatagrams: (d) => d.inMost, 'incomingMaxBufferedDatagrams=': count('inMost'),
  outgoingMaxBufferedDatagrams: (d) => d.outMost, 'outgoingMaxBufferedDatagrams=': count('outMost'),
  incomingHighWaterMark: (d) => d.inMost, 'incomingHighWaterMark=': count('inMost'),
  outgoingHighWaterMark: (d) => d.outMost, 'outgoingHighWaterMark=': count('outMost'),
} });
const datagramsOf = (t, bytes) => {
  const d = { t, bytes, queue: [], wait: null, going: [], writables: new Set(), writable: null, maxDatagramSize: 1024, incomingMaxAge: null, outgoingMaxAge: null, inMost: 128, outMost: 128 };
  d.readable = new T.ReadableStream({
    ...(bytes ? { type: 'bytes' } : {}),
    start(c) { d.c = c; },
    pull() { const p = d.wait = promise(); streams.handled(p.promise); giveDatagram(d); return p.promise; },
  }, { highWaterMark: 0 });
  return d;
};

// ---- the session ---------------------------------------------------------

/** The streams that the server opens. */
const incoming = (t) => {
  const q = { list: [], wait: null, over: false };
  q.give = () => { if (q.wait && q.list.length) { const w = q.wait; q.wait = null; q.c.enqueue(q.list.shift()()); w.yes(); } };
  q.add = (make) => { if (!q.over) { q.list.push(make); q.give(); } };
  q.stream = new T.ReadableStream({
    start(c) { q.c = c; },
    pull() { if (isOver(t)) return Promise.reject(late()); const p = q.wait = promise(); streams.handled(p.promise); q.give(); return p.promise; },
    cancel() { q.over = true; q.list = []; },
  }, { highWaterMark: 0 });
  return q;
};
/** Ends everything, with `info` if it ends as it should. */
const cleanup = (t, e, info = null) => {
  if (isOver(t)) return;
  const d = t.datagrams, writables = [...d.writables], sends = [...t.sends.values()], receives = [...t.receives.values()], asked = [...t.opens.values(), ...t.keys.values()];
  t.state = info ? 'closed' : 'failed';
  t.sends.clear(); t.receives.clear(); t.opens.clear(); t.keys.clear(); d.writables.clear();
  d.queue = []; d.going = [];
  for (const w of writables) { w.sizes = []; w.bytes = 0; goes(w); }
  for (const s of sends) s.fail(e);
  for (const r of receives) r.fail(e);
  for (const w of writables) w.c.error(e);
  for (const p of asked) p.no(late());
  const all = [t.bidi, t.uni];
  if (info) {
    t.closed.yes(info);
    for (const q of all) { q.list = []; try { q.c.close(); } catch {} }
    if (d.bytes) closeBytes(d.c); else try { d.c.close(); } catch {}
  } else {
    t.closed.no(e); t.ready.no(e);
    for (const q of all) { q.list = []; q.c.error(e); }
    d.c.error(e);
  }
};
const news = (t) => (kind, a, b, c) => {
  switch (kind) {
    case 'ready': {
      if (t.state !== 'connecting') return;
      t.state = 'connected';
      const hidden = ['wt-protocol', 'set-cookie', 'set-cookie2'], list = [];
      for (let i = 0; i < a.length; i += 2) { const n = a[i].toLowerCase(); if (!hidden.includes(n)) list.push([n, a[i + 1], n]); }
      t.responseHeaders = newHeaders(list, 'immutable');
      t.protocol = b; t.datagrams.maxDatagramSize = c;
      t.reliability = 'supports-unreliable';
      t.ready.yes(); return;
    }
    case 'most': t.datagrams.maxDatagramSize = a; return;
    case 'opened': { const p = t.opens.get(a); if (p) { t.opens.delete(a); p.yes(a); } return; }
    case 'refused': { const p = t.opens.get(a); if (p) { t.opens.delete(a); p.no(new QuotaExceededError('The server allows no more streams at the moment.')); } return; }
    case 'came': {
      // Its bytes may come before somebody asks for it.
      const o = { sendGroup: null, sendOrder: 0 };
      const readable = receiver(t, a), stream = b ? WebTransportBidirectionalStream({ readable, writable: sender(t, a, o) }) : readable;
      (b ? t.bidi : t.uni).add(() => stream); return;
    }
    case 'data': t.receives.get(a)?.data(b, c); return;
    case 'reset': t.receives.get(a)?.fail(failure('The stream was reset by the server.', 'stream', b)); return;
    case 'stopped': t.sends.get(a)?.fail(failure('The server does not want more.', 'stream', b)); return;
    case 'wrote': t.sends.get(a)?.wrote(); return;
    case 'done': t.sends.get(a)?.finish(); return;
    case 'datagram': { const d = t.datagrams; if (isOver(t)) return; d.queue.push({ b: new Uint8Array(a), at: Date.now() }); giveDatagram(d); return; }
    case 'gone': { const w = t.datagrams.going.shift(); if (w) { w.bytes -= w.sizes.shift() ?? 0; goes(w); } return; }
    case 'draining': t.draining.yes(); return;
    case 'closed': cleanup(t, failure('The session is closed.'), { closeCode: a, reason: b }); return;
    case 'lost': cleanup(t, failure('Connection lost.')); return;
    case 'failed': cleanup(t, failure('Opening handshake failed.')); return;
    case 'keys': { const p = t.keys.get(a); t.keys.delete(a); if (b) p?.yes(new Uint8Array(b)); else p?.no(error('OperationError', 'The keys could not be made.')); }
  }
};
const HASH = [['algorithm', str, REQUIRED], ['value', bytesOf, REQUIRED]];
const OPTIONS = [
  ['allowPooling', flag, false], ['anticipatedConcurrentIncomingBidirectionalStreams', orNull(short), null], ['anticipatedConcurrentIncomingUnidirectionalStreams', orNull(short), null],
  ['congestionControl', among(['default', 'throughput', 'low-latency'], 'WebTransportCongestionControl'), 'default'], ['datagramsReadableType', among(['bytes'], 'ReadableStreamType')],
  ['headers', (v) => new Headers(v)], ['protocols', (v) => sequence(v).map(str), []], ['requireUnreliable', flag, false],
  ['serverCertificateHashes', (v) => sequence(v).map((h) => read(h, 'WebTransportHash', HASH)), []],
];
const open = (t, both, options) => {
  const o = sendOptions(t, options, 'WebTransportSendStreamOptions', [['waitUntilAvailable', flag, false]]);
  if (isOver(t)) throw late();
  const p = promise(), n = t.next += 2;
  t.opens.set(n, p);
  N.carrierDo(t.id, 'open', n, both, o.sendOrder, o.waitUntilAvailable);
  // The stream has to be there before anything that comes on it.
  const make = p.yes;
  p.yes = () => { const writable = sender(t, n, o); make(both ? WebTransportBidirectionalStream({ readable: receiver(t, n), writable }) : writable); };
  return p.promise;
};
shapes(`WebTransport | new(1 exportKeyingMaterial{3 ready~ reliability congestionControl anticipatedConcurrentIncomingUnidirectionalStreams= anticipatedConcurrentIncomingBidirectionalStreams= responseHeaders protocol closed~ draining~ close( datagrams createBidirectionalStream{ incomingBidirectionalStreams createUnidirectionalStream{ incomingUnidirectionalStreams createSendGroup( .supportsReliableOnly`, { WebTransport: {
  new(url, options = undefined) {
    const how = "Failed to construct 'WebTransport'";
    url = usv(url);
    const o = read(options, 'WebTransportOptions', OPTIONS);
    let u;
    try { u = new URL(url); } catch { throw error('SyntaxError', `${how}: The URL '${url}' is invalid.`); }
    if (u.protocol !== 'https:') throw error('SyntaxError', `${how}: The URL's scheme must be 'https'. '${u.protocol.slice(0, -1)}' is not allowed.`);
    if (u.href.includes('#')) throw error('SyntaxError', `${how}: The URL contains a fragment identifier ('${u.hash}'). Fragment identifiers are not allowed in WebTransport URLs.`);
    if (o.allowPooling && o.serverCertificateHashes.length) throw error('NotSupportedError', `${how}: serverCertificateHashes cannot be used with allowPooling.`);
    for (const p of o.protocols) if (!/^[\x20-\x7e]{1,512}$/.test(p)) throw error('SyntaxError', `${how}: The subprotocol '${p}' is invalid.`);
    if (new Set(o.protocols).size !== o.protocols.length) throw error('SyntaxError', `${how}: The subprotocol list contains duplicates.`);
    const headers = newHeaders([], 'request');
    for (const [n, v] of o.headers ? headerList(o.headers) : []) {
      if (n === 'wt-available-protocols') throw new TypeError(`${how}: The header 'wt-available-protocols' must not be set.`);
      Reflect.apply(Headers.prototype.append, headers, [n, v]);
    }
    const uni = o.anticipatedConcurrentIncomingUnidirectionalStreams, bidi = o.anticipatedConcurrentIncomingBidirectionalStreams;
    const t = {
      state: 'connecting', ready: promise(), closed: promise(), draining: promise(), reliability: 'pending', congestionControl: 'default', responseHeaders: null, protocol: '',
      anticipatedConcurrentIncomingUnidirectionalStreams: uni, anticipatedConcurrentIncomingBidirectionalStreams: bidi, sends: new Map(), receives: new Map(), opens: new Map(), keys: new Map(), next: -1, asked: 0,
    };
    streams.handled(t.ready.promise); streams.handled(t.closed.promise);
    t.bidi = incoming(t); t.uni = incoming(t);
    t.datagrams = datagramsOf(t, o.datagramsReadableType === 'bytes'); t.duplex = WebTransportDatagramDuplexStream(t.datagrams);
    // A list of hashes that we do not know trusts nobody.
    const known = o.serverCertificateHashes.filter((h) => h.algorithm.toLowerCase() === 'sha-256').map((h) => h.value);
    const hashes = o.serverCertificateHashes.length && !known.length ? [new Uint8Array(1)] : known;
    t.id = N.carrier(u.href, headerList(headers).flatMap(([n, v]) => [n, v]), o.protocols, hashes, Math.max(uni ?? 0, 100), Math.max(bidi ?? 0, 100), news(t));
    return t;
  },
  ready: (t) => t.ready.promise, closed: (t) => t.closed.promise, draining: (t) => t.draining.promise,
  datagrams: (t) => t.duplex, incomingBidirectionalStreams: (t) => t.bidi.stream, incomingUnidirectionalStreams: (t) => t.uni.stream,
  'anticipatedConcurrentIncomingUnidirectionalStreams=': orNull(short), 'anticipatedConcurrentIncomingBidirectionalStreams=': orNull(short),
  close(t, info = undefined) {
    const o = read(info, 'WebTransportCloseInfo', [['closeCode', uint, 0], ['reason', usv, '']]);
    if (isOver(t)) return;
    const was = t.state;
    N.carrierDo(t.id, 'close', o.closeCode, o.reason);
    if (was === 'connecting') cleanup(t, failure('close() is called while connecting.'));
    else cleanup(t, failure('The session is closed.'), { closeCode: o.closeCode, reason: o.reason });
  },
  createBidirectionalStream: (t, o) => open(t, true, o),
  createUnidirectionalStream: (t, o) => open(t, false, o),
  createSendGroup(t) { if (isOver(t)) throw late(); return WebTransportSendGroup({ t, list: new Set() }); },
  exportKeyingMaterial(t, label, context, size) {
    label = bytesOf(label); context = bytesOf(context); size = uint(size);
    if (label.length > 255 || context.length > 255) throw new RangeError('The label and the context must not be longer than 255 bytes.');
    if (size === 0 || size > 4096) throw new RangeError('The length must be between 1 and 4096.');
    if (isOver(t)) throw late();
    const p = promise(), n = ++t.asked;
    t.keys.set(n, p);
    N.carrierDo(t.id, 'keys', n, label, context, size);
    return p.promise;
  },
  supportsReliableOnly: () => false,
} });
return out;
})
