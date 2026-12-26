(function (N, global, T) {
'use strict';
// What of WebRTC pages and workers share: data channels, which can move to a
// worker, and encoded frames that go through scripts
// (https://w3c.github.io/webrtc-encoded-transform/). See `calls.js`.
const { Object, Reflect, Map, Set, TypeError, RangeError, Promise, Number, Array, ArrayBuffer, Uint8Array, setTimeout, error, sequence, isView, viewBytes, Blob, performance, copies, moves, Event, ReadableStream, WritableStream, expose, pack, unpack, transfers, portTalk, workerPort } = T;
const { shapes, read, str, dbl, uint, int, REQUIRED } = T.makers();
const out = {}, how = {}, callable = (f) => typeof f === 'function', task = (f) => setTimeout(f, 0), page = N.isPage();

// ---- data channels -------------------------------------------------------

/** A channel. `back` has what sends and closes; `far` is the port to the world
 * that the object has moved to. */
function newChannel(d) {
  d = { bufferedAmount: 0, bufferedAmountLowThreshold: 0, binaryType: 'arraybuffer', sent: [0, 0], got: [0, 0], line: Promise.resolve(), blobs: 0, far: null, fixed: false, ...d };
  d.o = out.RTCDataChannel(d);
  // It can only move before anything else could happen to it.
  task(() => { d.fixed = true; });
  return d;
}
const fail = (o, make) => N.fire(o, page && make ? make() : new Event('error'));
/** Something happens to a channel; if it has moved, then at its new place. */
function happen(d, what, v = undefined, more = undefined) {
  const here = !d.far;
  if (!here) d.far.tell(what, v);
  switch (what) {
    case 'id': d.id = v; break;
    case 'most': d.most = v; break;
    case 'open': d.readyState = 'open'; if (here) N.fire(d.o, 'open'); break;
    case 'message':
      if (d.readyState !== 'open') break;
      d.got[0]++; d.got[1] += typeof v === 'string' ? bytesIn(v) : v.byteLength;
      if (here) N.fire(d.o, new global.MessageEvent('message', { data: typeof v === 'string' || d.binaryType === 'arraybuffer' ? v : new Blob([v]), origin: d.origin ?? '' }));
      break;
    case 'waiting': {
      const was = d.bufferedAmount;
      d.bufferedAmount = Math.min(was, v);
      if (here && was > d.bufferedAmountLowThreshold && d.bufferedAmount <= d.bufferedAmountLowThreshold) N.fire(d.o, 'bufferedamountlow');
      break;
    }
    case 'closing': if (d.readyState === 'closing' || d.readyState === 'closed') break; d.readyState = 'closing'; if (here) N.fire(d.o, 'closing'); break;
    case 'close':
      if (d.readyState === 'closed') break;
      d.readyState = 'closed';
      if (here) { if (v) fail(d.o, more); N.fire(d.o, 'close'); }
      break;
    case 'gone': d.readyState = 'closed'; break;
  }
  if (what === 'close' || what === 'gone') d.far?.close();
}
const Math = global.Math, bytesIn = (t) => new global.TextEncoder().encode(t).length;
how.RTCDataChannel = {
  'binaryType='(v) { v = `${v}`; return v === 'blob' || v === 'arraybuffer' ? v : undefined; },
  'bufferedAmountLowThreshold=': uint,
  reliable: (d) => d.maxPacketLifeTime === null && d.maxRetransmits === null,
  close(d) {
    if (d.readyState === 'closing' || d.readyState === 'closed') return;
    const was = d.readyState;
    d.readyState = 'closing';
    d.line.then(() => d.back.shut(was));
  },
  send(d, data) {
    if (d.readyState !== 'open') throw error('InvalidStateError', "Failed to execute 'send' on 'RTCDataChannel': RTCDataChannel.readyState is not 'open'");
    const blob = data instanceof Blob, buffer = isView(data) || N.kind(data) === 'buffer';
    if (!blob && !buffer) data = `${data}`.toWellFormed();
    const size = blob ? data.size : buffer ? data.byteLength : bytesIn(data);
    if (size > d.back.most()) throw new TypeError("Failed to execute 'send' on 'RTCDataChannel': Message too large (it can't be sent).");
    d.bufferedAmount += size; d.sent[0]++; d.sent[1] += size;
    if (blob || d.blobs) {
      // What comes after a blob waits for it.
      const v = buffer ? viewBytes(data).slice() : data;
      d.blobs++;
      d.line = d.line.then(() => blob ? data.arrayBuffer() : v).then((v) => { d.blobs--; d.back.say(blob ? new Uint8Array(v) : v); });
    } else d.back.say(data);
  },
};
Object.assign(out, shapes(`
RTCDataChannel : EventTarget | label ordered maxPacketLifeTime maxRetransmits protocol negotiated id readyState bufferedAmount bufferedAmountLowThreshold= onopen! onbufferedamountlow! onerror! onclosing! onclose! close( onmessage! binaryType= send(1 reliable
`, how));
const KEPT = ['label', 'ordered', 'maxPacketLifeTime', 'maxRetransmits', 'protocol', 'negotiated', 'id', 'readyState', 'bufferedAmount', 'bufferedAmountLowThreshold', 'binaryType', 'origin'];
moves('RTCDataChannel', out.RTCDataChannel.is, (o) => { const d = out.RTCDataChannel.of(o); return d.fixed || !!d.far || d.sent[0] > 0; }, (o, put) => {
  const d = out.RTCDataChannel.of(o), [a, b] = N.ports();
  for (const k of KEPT) put.raw(d[k] ?? null);
  put.raw(d.back.most()); put.raw(b);
  d.far = portTalk(a, (what, v) => {
    if (what === 'say') { d.bufferedAmount += typeof v === 'string' ? bytesIn(v) : v.byteLength; d.sent[0]++; d.sent[1] += typeof v === 'string' ? bytesIn(v) : v.byteLength; if (d.readyState === 'open') d.back.say(typeof v === 'string' ? v : new Uint8Array(v)); }
    else if (what === 'shut' && d.readyState !== 'closed') { const was = d.readyState; d.readyState = 'closing'; d.back.shut(was); }
  });
  N.portGive(b);
}, (raw) => {
  const s = {};
  for (const k of KEPT) s[k] = raw();
  s.most = raw();
  const id = raw();
  N.portTake(id);
  const d = newChannel({ ...s, back: { say: (v) => port.tell('say', typeof v === 'string' ? v : viewBytes(v).slice().buffer), shut: () => port.tell('shut'), most: () => d.most } });
  const port = portTalk(id, (what, v) => happen(d, what, v));
  return d.o;
});

// ---- encoded frames ------------------------------------------------------

const seq = (to) => (v) => sequence(v, 'metadata').map(to), octet = (v) => v & 0xff, short = (v) => v << 16 >> 16, long = (v) => Math.trunc(Number(v)) || 0;
const COMMON = [['captureTime', dbl], ['contributingSources', seq(uint)], ['mimeType', str], ['payloadType', octet], ['receiveTime', dbl], ['rtpTimestamp', uint], ['senderCaptureTimeOffset', dbl], ['synchronizationSource', uint]];
const META = {
  video: [...COMMON, ['dependencies', seq(long)], ['frameId', long], ['height', (v) => v & 0xffff], ['spatialIndex', uint], ['temporalIndex', uint], ['timestamp', long], ['width', (v) => v & 0xffff]],
  audio: [...COMMON, ['audioLevel', dbl], ['sequenceNumber', short]],
};
const deep = (m) => { const o = {}; for (const k in m) o[k] = Array.isArray(m[k]) ? [...m[k]] : m[k]; return o; };
function bytesOf(s) {
  if (s.data.detached) throw error('DataCloneError', 'The data of the frame is detached.');
  return s.data.slice(0);
}
const nameOf = (kind) => kind === 'video' ? 'RTCEncodedVideoFrame' : 'RTCEncodedAudioFrame';
for (const kind of ['video', 'audio']) {
  const name = nameOf(kind);
  how[name] = {
    new(other, options = undefined) {
      if (!out[name].is(other)) throw new TypeError(`Failed to construct '${name}': parameter 1 is not of type '${name}'.`);
      const s = out[name].of(other), o = read(options, `${name}Options`, [['metadata', (v) => read(v, `${name}Metadata`, META[kind])]]);
      return { kind, type: s.type, data: bytesOf(s), meta: { ...deep(s.meta), ...o.metadata } };
    },
    'data='(v) {
      if (N.kind(v) !== 'buffer' || Reflect.apply(Object.prototype.toString, v, []) === '[object SharedArrayBuffer]') throw new TypeError(`Failed to set the 'data' property on '${name}': Failed to convert value to 'ArrayBuffer'.`);
      if (v.resizable) throw new TypeError(`Failed to set the 'data' property on '${name}': The provided ArrayBuffer is resizable.`);
      return v;
    },
    getMetadata: (s) => deep(s.meta), timestamp: (s) => s.meta.rtpTimestamp,
  };
}
Object.assign(out, shapes(`
RTCEncodedVideoFrame | new(1 type timestamp data= getMetadata(
RTCEncodedAudioFrame | new(1 timestamp data= getMetadata(
`, how));
for (const kind of ['video', 'audio']) {
  const name = nameOf(kind);
  copies(name, out[name].is, (o, put) => { const s = out[name].of(o); put.raw(T.agents()); put.raw(s.type); put(s.meta); put(s.data); },
    (get) => { T.nearby(get.raw(), `An ${name}`); return out[name]({ kind, type: get.raw(), meta: get(), data: get() }); });
}
/** Takes the bytes of a frame that is given away. Its buffer goes with them,
 * or, for the older streams, the frame only loses it. */
function given(s, strict) {
  if (strict) return s.data.transfer();
  const b = s.data.slice(0);
  s.data = new ArrayBuffer(0); s.data.transfer();
  return b;
}
const isFrame = (kind, v) => kind ? out[nameOf(kind)].is(v) : out.RTCEncodedVideoFrame.is(v) || out.RTCEncodedAudioFrame.is(v);
const stateOf = (v) => (out.RTCEncodedVideoFrame.is(v) ? out.RTCEncodedVideoFrame : out.RTCEncodedAudioFrame).of(v);
/** The two ends that a script sees. `put` gets the state of a frame and its
 * bytes; `strict` says that only frames that came from here, in order, count. */
function ends(strict, put, kindOf) {
  const e = { count: 0, last: 0, over: false };
  let at;
  e.readable = new ReadableStream({ start(c) { at = c; }, cancel() { e.over = true; } }, { highWaterMark: 0 });
  e.writable = new WritableStream({
    write(v) {
      if (!isFrame(kindOf(), v)) throw new TypeError('Invalid frame.');
      const s = stateOf(v);
      if (strict) {
        if (s.owner !== e || !(s.count > e.last)) return;
        if (s.data.detached) return;
        e.last = s.count;
      } else if (s.data.detached) throw error('OperationError', 'Failed to write a frame: it was already given away.');
      put(s, given(s, strict));
    },
  });
  e.frame = (kind, type, meta, data) => {
    if (e.over) return;
    if (meta.receiveTime !== undefined) meta.receiveTime = Math.max(0, meta.receiveTime - performance.timeOrigin);
    const f = out[nameOf(kind)]({ kind, type, meta, data, owner: e, count: ++e.count });
    at.enqueue(f);
  };
  e.end = () => { if (e.over) return; e.over = true; try { at.close(); } catch {} };
  return e;
}

// ---- transforms that run in a worker -------------------------------------

if (page) {
  how.RTCRtpScriptTransform = {
    new(worker, options = undefined, transfer = undefined) {
      let port = workerPort(worker);
      if (!port && worker !== null && typeof worker === 'object') port = workerPort(worker.worker);
      if (!port) throw new TypeError("Failed to construct 'RTCRtpScriptTransform': parameter 1 is not of type 'Worker'.");
      const what = "'RTCRtpScriptTransform'", s = { owner: null, used: false }, list = pack(options, transfer === undefined ? [] : transfers(sequence(transfer, 'transfer'), what), what), [a, b] = N.ports();
      s.port = portTalk(a, (kind, v) => {
        const x = s.owner;
        if (kind === 'write') x?.put(v);
        else if (kind === 'key') s.asks.push(v), x?.wantKey(v);
        else if (kind === 'request') { x?.request(); s.port.tell('done', v); }
      });
      s.asks = [];
      N.portGive(b);
      N.portPost(port, ['transform', b, ...list]);
      return s;
    },
  };
  Object.assign(out, shapes('RTCRtpScriptTransform | new(1', how));
  /** Puts a transform between; `x` is what is done with what comes back. */
  out.attach = (o, x) => {
    const s = out.RTCRtpScriptTransform.of(o);
    if (s.used) throw error('InvalidStateError', 'The transform is already in use.');
    s.used = true; s.owner = x;
    s.port.tell('role', [x.side, x.kind]);
    return {
      frame: (type, meta, data) => s.port.tell('frame', [type, meta, data]),
      keyed(rid, answers) { for (const a of [...s.asks]) if (a[1] === rid || a[1] === undefined) { s.asks.splice(s.asks.indexOf(a), 1); s.port.tell('done', [a[0]]); } },
      failed: (id, name) => { s.asks = s.asks.filter((a) => a[0] !== id); s.port.tell('failed', [id, name]); },
      wanted: (rid) => s.port.tell('wanted', rid),
      end() { s.owner = null; s.port.tell('end'); }, drop() { s.owner = null; },
    };
  };
} else {
  how.RTCRtpScriptTransformer = {
    readable: (s) => s.ends.readable, writable: (s) => s.ends.writable,
    generateKeyFrame(s, rid = undefined) {
      if (s.role?.[0] !== 'sender' || s.role[1] !== 'video') throw error('InvalidStateError', "Failed to execute 'generateKeyFrame' on 'RTCRtpScriptTransformer': This is not the transformer of a video sender.");
      if (rid !== undefined && !/^[a-z0-9]{1,255}$/i.test(rid = `${rid}`)) throw new TypeError("Failed to execute 'generateKeyFrame' on 'RTCRtpScriptTransformer': Invalid rid.");
      return s.ask('key', rid);
    },
    sendKeyFrameRequest(s) {
      if (s.role?.[0] !== 'receiver' || s.role[1] !== 'video') throw error('InvalidStateError', "Failed to execute 'sendKeyFrameRequest' on 'RTCRtpScriptTransformer': This is not the transformer of a video receiver.");
      return s.ask('request');
    },
  };
  Object.assign(out, shapes('RTCRtpScriptTransformer : EventTarget | readable generateKeyFrame{ sendKeyFrameRequest{ writable onkeyframerequest! options', how));
  const { event } = T.makers();
  event('RTCTransformEvent', [['transformer', (v) => v, REQUIRED]]);
  const rids = new global.WeakMap();
  const K = class KeyFrameRequestEvent extends Event {
    constructor(type, rid = undefined) { if (!arguments.length) throw new TypeError("Failed to construct 'KeyFrameRequestEvent': 1 argument required, but only 0 present."); super(type); rids.set(this, rid === undefined ? null : `${rid}`); }
    get rid() { if (!rids.has(this)) throw new TypeError('Illegal invocation'); return rids.get(this); }
  };
  Object.defineProperty(K.prototype, 'rid', { enumerable: true });
  expose('KeyFrameRequestEvent', K);
  /** A page has made a transform for this worker. */
  out.begin = (id, list) => {
    const asks = new Map();
    let count = 0, options;
    N.portTake(id);
    try { [options] = unpack(list); } catch { return; }
    const s = { options, role: null, ask: (kind, ...v) => new Promise((ok, no) => { asks.set(++count, [ok, no]); port.tell(kind, [count, ...v]); }) };
    s.ends = ends(true, (f, bytes) => port.tell('write', [f.meta.synchronizationSource, f.meta.rtpTimestamp, f.type, bytes, f.n]), () => s.role?.[1]);
    const o = out.RTCRtpScriptTransformer(s);
    N.fire(global, new global.RTCTransformEvent('rtctransform', { transformer: o }));
    const port = portTalk(id, (kind, v) => {
      if (kind === 'frame') s.ends.frame(s.role[1], ...v);
      else if (kind === 'role') s.role = v;
      else if (kind === 'end') s.ends.end();
      else if (kind === 'wanted') N.fire(o, new K('keyframerequest', v));
      else { const a = asks.get(v[0]); asks.delete(v[0]); if (kind === 'done') a?.[0](); else a?.[1](error(v[1], 'There is no such stream.')); }
    });
  };
}
return Object.assign(out, { newChannel, happen, ends });
})
