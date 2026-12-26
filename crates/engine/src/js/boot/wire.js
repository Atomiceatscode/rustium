(function (N, global, T) {
'use strict';
// Streams over WebSockets, and requests that are only sent once a page goes.
const { Object, Reflect, Map, Set, WeakMap, TypeError, RangeError, Promise, Number, Math, JSON, ArrayBuffer, Uint8Array, setTimeout, clearTimeout, SECRET, error, need, sequence, usv, isView, encodeText,
  DOMException, AbortSignal, WritableStream, ReadableStream, streams, socketAddress, signalState, HREF, ORIGIN, PROTOCOL, HOSTNAME, Request, requestState, bodies, headerList, load, origin, isPage, expose, QuotaExceededError } = T;
const { read, REQUIRED, dbl, shapes } = T.makers();
const out = {}, promise = () => { const p = {}; p.promise = new Promise((yes, no) => { p.yes = yes; p.no = no; }); return p; };

// ---- WebSocketStream (https://websockets.spec.whatwg.org/) ----------------

const code = (v) => { v = Number(v); if (v !== v || Math.abs(v) === Infinity || Math.trunc(v) < 0 || Math.trunc(v) > 65535) throw new TypeError("Failed to read the 'closeCode' property from 'WebSocketCloseInfo': Value is outside the 'unsigned short' value range."); return Math.trunc(v); };
const CLOSE = [['closeCode', code], ['reason', usv, '']];
/** What a connection is to be closed with. */
const closeWith = (o, how) => {
  let { closeCode = null, reason } = o;
  if (closeCode !== null && closeCode !== 1000 && !(closeCode >= 3000 && closeCode <= 4999)) throw error('InvalidAccessError', `${how}: The close code must be either 1000, or between 3000 and 4999. ${closeCode} is neither.`);
  if (closeCode === null && reason !== '') closeCode = 1000;
  if (encodeText(reason).length > 123) throw error('SyntaxError', `${how}: The close reason must not be greater than 123 UTF-8 bytes.`);
  return { closeCode, reason };
};
const { WebSocketError } = shapes('WebSocketError : DOMException | new(0 closeCode reason', { WebSocketError: {
  new: (message = '', init = undefined) => ({ message: `${message}`, ...closeWith(read(init, 'WebSocketCloseInfo', CLOSE), "Failed to construct 'WebSocketError'") }),
  up: (s) => [s.message, 'WebSocketError'],
} });
const socket = (s) => {
  const over = (closeCode, reason, clean) => {
    const was = s.state;
    if (was === 'closed') return;
    s.state = 'closed';
    if (was === 'connecting') { const e = WebSocketError({ message: 'WebSocket closed before it was open.', closeCode: null, reason: '' }); s.opened.no(e); s.closed.no(e); return; }
    const late = () => error('InvalidStateError', 'The WebSocket is closed.');
    if (clean) {
      s.closed.yes({ closeCode, reason });
      try { s.incoming.close(); } catch {}
      if (!s.ends) s.outgoing.error(late());
      return;
    }
    const e = WebSocketError({ message: 'The WebSocket was closed uncleanly.', closeCode, reason }), waits = s.writes.length > 0, w = waits ? late() : e;
    s.closed.no(e); s.incoming.error(e); s.outgoing.error(w);
    for (const x of s.writes.splice(0)) x.no(w);
  };
  const close = (how) => {
    if (s.state === 'closing' || s.state === 'closed') return;
    const { closeCode, reason } = how;
    if (s.state === 'connecting') { over(null, '', false); N.socketClose(s.id, undefined, ''); return; }
    s.state = 'closing';
    N.socketClose(s.id, closeCode ?? undefined, reason);
    // Whatever else comes is of no interest, but the end comes after it.
    N.socketTake(s.id);
  };
  const reasonOf = (e) => WebSocketError.is(e) ? WebSocketError.of(e) : { closeCode: null, reason: '' };
  const begin = (protocol) => {
    s.state = 'open';
    const readable = new ReadableStream({
      start(c) { s.incoming = c; },
      pull() { N.socketTake(s.id); return new Promise((f) => { s.pulled = f; }); },
      cancel(e) { close(reasonOf(e)); },
    }, { highWaterMark: 1 });
    const writable = new WritableStream({
      start(c) { s.outgoing = c; },
      write(chunk) {
        const kind = N.kind(chunk);
        if (kind === 'buffer' ? chunk.resizable : kind === 'view' && (!(chunk.buffer instanceof ArrayBuffer) || chunk.buffer.resizable)) throw new TypeError('The provided buffer must be neither shared nor resizable.');
        const p = promise();
        s.writes.push(p);
        N.socketSend(s.id, kind === 'buffer' || kind === 'view' ? chunk : usv(chunk));
        return p.promise;
      },
      close() { s.ends = true; close({ closeCode: null, reason: '' }); return s.closed.promise.then(() => undefined); },
      abort(e) { close(reasonOf(e)); },
    }, { highWaterMark: 1 });
    s.opened.yes({ extensions: '', protocol, readable, writable });
  };
  s.id = N.socket(s.url, s.protocols, (kind, a, reason, clean) => {
    switch (kind) {
      case 'open': if (s.state === 'connecting') begin(a); return;
      case 'sent': s.writes.shift()?.yes(); return;
      case 'text': case 'binary':
        if (s.state !== 'open') { N.socketTake(s.id); return; }
        s.incoming.enqueue(kind === 'text' ? a : new Uint8Array(a)); s.pulled?.(); return;
      case 'close': over(a, reason, clean);
    }
  }, true);
  s.close = close;
};
shapes('WebSocketStream | new(1 url opened closed close(', { WebSocketStream: {
  new(url, options = undefined) {
    const how = "Failed to construct 'WebSocketStream'";
    url = usv(url);
    const o = read(options, 'WebSocketStreamOptions', [['protocols', (v) => sequence(v).map((p) => `${p}`), []], ['signal', (v) => { if (!(v instanceof AbortSignal)) throw new TypeError(`${how}: Failed to convert value to 'AbortSignal'.`); return v; }]]);
    const s = { url: socketAddress(url, o.protocols, how).href, protocols: o.protocols, state: 'connecting', opened: promise(), closed: promise(), writes: [] };
    streams.handled(s.opened.promise); streams.handled(s.closed.promise);
    const give = (e) => { s.state = 'closed'; s.opened.no(e); s.closed.no(e); };
    if (o.signal?.aborted) { s.close = () => {}; give(o.signal.reason); return s; }
    socket(s);
    if (o.signal) signalState(o.signal).steps.push(() => { if (s.state === 'connecting') { give(o.signal.reason); N.socketClose(s.id, undefined, ''); } });
    return s;
  },
  opened: (s) => s.opened.promise, closed: (s) => s.closed.promise,
  close(s, info = undefined) { s.close(closeWith(read(info, 'WebSocketCloseInfo', CLOSE), "Failed to execute 'close' on 'WebSocketStream'")); },
} });

// ---- fetchLater (https://fetch.spec.whatwg.org/#fetch-later) ---------------

if (isPage && global.isSecureContext) {
  const { FetchLaterResult } = shapes('FetchLaterResult | activated');
  /** Requests that wait, of all documents of the page. */
  const waiting = (N.shared().fetchLater ??= new Set()), mine = new Set(), key = global.parent !== global && !sameAsTop() ? {} : waiting;
  function sameAsTop() { try { return global.top.location.origin === origin(); } catch { return false; } }
  const safe = (p) => p[PROTOCOL] === 'https:' || p[PROTOCOL] === 'http:' && /^(localhost|.*\.localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(p[HOSTNAME]);
  const send = (w) => {
    if (!waiting.delete(w)) return;
    mine.delete(w); clearTimeout(w.timer);
    w.state.activated = true;
    const { s } = w;
    load({ ...s, keepalive: true, referrer: s.referrer === 'about:client' ? undefined : s.referrer, policy: s.referrerPolicy || undefined, headers: headerList(s.headers), body: w.bytes }, () => {});
  };
  global.addEventListener('pagehide', () => { for (const w of [...mine]) send(w); }, { capture: true });
  out.fetchLater = (input, init) => {
    const how = "Failed to execute 'fetchLater' on 'Window'";
    const r = new Request(input, init), s = requestState(r);
    if (s.signal.aborted) throw s.signal.reason;
    const wait = read(init, 'DeferredRequestInit', [['activateAfter', dbl]]).activateAfter;
    if (wait < 0) throw new RangeError(`${how}: fetchLater's activateAfter cannot be negative.`);
    if (!N.isActive()) throw new TypeError(`${how}: The document is not fully active.`);
    if (!safe(s.parts)) throw new TypeError(`${how}: fetchLater is only supported over HTTPS.`);
    const b = bodies.get(r);
    if (b.stream) throw new TypeError(`${how}: fetchLater doesn't support a body of a stream.`);
    const bytes = b.bytes ?? null;
    // Each origin that is told something gets so much, and all of them more;
    // a frame of another origin has only a little.
    const from = s.referrer === 'about:client' ? N.pageUrl().split('#')[0].length : s.referrer === '' || s.referrer === 'no-referrer' ? 0 : s.referrer.length;
    const size = s.parts[HREF].length + from + headerList(s.headers).reduce((n, [k, v]) => n + k.length + v.length, 0) + (bytes?.byteLength ?? 0);
    const all = [...waiting].filter((w) => w.key === key), sum = (l) => l.reduce((n, w) => n + w.size, 0);
    const most = N.allows('deferred-fetch') && key === waiting ? 524288 : N.allows('deferred-fetch') || N.allows('deferred-fetch-minimal') ? 8192 : 0;
    const left = Math.max(0, Math.min(most - sum(all), 65536 - sum(all.filter((w) => w.to === s.parts[ORIGIN]))));
    if (size > left) throw new QuotaExceededError(`${how}: fetchLater exceeds its quota.`, { quota: left, requested: size });
    const state = { activated: false }, w = { key, to: s.parts[ORIGIN], size, s, bytes, state, timer: 0 };
    waiting.add(w); mine.add(w);
    signalState(s.signal).steps.push(() => { if (waiting.delete(w)) { mine.delete(w); clearTimeout(w.timer); } });
    if (wait !== undefined) w.timer = setTimeout(() => send(w), wait);
    return FetchLaterResult(state);
  };
}
return out;
})
