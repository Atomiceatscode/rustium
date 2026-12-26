(function (N, global, T) {
'use strict';
// Encrypted Media Extensions (https://w3c.github.io/encrypted-media/), with
// the one key system that everybody has: Clear Key, where pages have the keys.
const { Object, Array, Promise, WeakMap, Map, Set, TypeError, String, Uint8Array, ArrayBuffer, JSON, Math, setTimeout, error, need, sequence, isView, viewBytes, pairs, extend, atob, btoa, origin, QuotaExceededError, isMedia, uuid } = T;
const parseInt = global.parseInt, { read, REQUIRED, str, among, orNull, event, shapes } = T.makers();
const out = {}, fire = (o, e) => N.fire(o, e), later = (f) => setTimeout(f);
const CLEAR = 'org.w3.clearkey', COMMON = '1077efecc0b24d02ace33c1e52e2fb4b', MOST = 65536;
const TYPES = ['webm', 'cenc', 'keyids'], SESSIONS = ['temporary', 'persistent-license'];
const buffer = (v, name) => { if (!(v instanceof ArrayBuffer) && !isView(v) || Object.prototype.toString.call(v.buffer) === '[object SharedArrayBuffer]') throw new TypeError(`Failed to convert value to 'BufferSource' for '${name}'.`); return new Uint8Array(viewBytes(v)); };
const hex = (b) => { let s = ''; for (const x of b) s += (x < 16 ? '0' : '') + x.toString(16); return s; };
const unhex = (s) => { const b = new Uint8Array(s.length / 2); for (let i = 0; i < b.length; i++) b[i] = parseInt(s.slice(i * 2, i * 2 + 2), 16); return b; };

const toText = (b) => { let s = ''; for (const x of b) s += String.fromCharCode(x); return s; };
const encode = (b) => btoa(toText(b)).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
/** Bytes from base64url without padding, or nothing. */
const decode = (s) => {
  if (typeof s !== 'string' || !/^[\w-]*$/.test(s) || s.length % 4 === 1) return null;
  const t = atob(s.replaceAll('-', '+').replaceAll('_', '/')), b = new Uint8Array(t.length);
  for (let i = 0; i < b.length; i++) b[i] = t.charCodeAt(i);
  return b;
};
const parse = (b) => { for (const x of b) if (x > 127) return null; try { return JSON.parse(toText(b)); } catch { return null; } };

const MediaEncryptedEvent = event('MediaEncryptedEvent', [['initDataType', str, ''], ['initData', orNull((v) => { if (!(v instanceof ArrayBuffer)) throw new TypeError("Failed to convert value to 'ArrayBuffer'."); return v; }), null]]);
out.encrypted = (e, type, data) => fire(e, new MediaEncryptedEvent('encrypted', { initDataType: type, initData: data }));
if (!global.isSecureContext) return out;

const MESSAGES = ['license-request', 'license-renewal', 'license-release', 'individualization-request'];
const MediaKeyMessageEvent = event('MediaKeyMessageEvent', [['message', (v) => { if (!(v instanceof ArrayBuffer)) throw new TypeError("Failed to convert value to 'ArrayBuffer'."); return v; }, REQUIRED], ['messageType', among(MESSAGES, 'MediaKeyMessageType'), REQUIRED]]);

// ---- which configurations there are ---------------------------------------

const VIDEO = /^(?:avc[13]\.|hvc1\.|hev1\.|vp8$|vp08\.|vp9$|vp09\.|av01\.)/, AUDIO = /^(?:mp4a\.|opus$|vorbis$|flac$|mp3$)/i;
/** Whether what a capability says can be played. */
function plays(type, kind) {
  const [essence, ...rest] = type.split(/;(?=(?:[^"]*"[^"]*")*[^"]*$)/), codecs = [];
  let seen = false;
  if (!new RegExp(`^\\s*${kind}/(?:mp4|webm)\\s*$`, 'i').test(essence)) return false;
  for (const p of rest) {
    const at = p.indexOf('='), name = p.slice(0, at < 0 ? p.length : at).trim();
    if (at < 0 || !/^[!#$%&'*+.^`|~\w-]+$/.test(name)) continue;
    if (name.toLowerCase() !== 'codecs') return false;
    if (seen) continue;
    seen = true;
    codecs.push(...p.slice(at + 1).trim().replace(/^"(.*)"$/, '$1').split(',').map((c) => c.trim()));
  }
  const fine = kind === 'video' ? VIDEO : AUDIO;
  return codecs.length > 0 && codecs.every((c) => fine.test(c)) && N.canPlay(`${essence.trim().toLowerCase()}; codecs="${codecs.join(', ')}"`, true) > 0;
}
const needs = among(['required', 'optional', 'not-allowed'], 'MediaKeysRequirement');
const capability = (v) => read(v, 'MediaKeySystemMediaCapability', [['contentType', str, ''], ['encryptionScheme', orNull(str), null], ['robustness', str, '']]);
const list = (to) => (v) => sequence(v).map(to);
const configuration = (v) => read(v, 'MediaKeySystemConfiguration', [['audioCapabilities', list(capability), []], ['distinctiveIdentifier', needs, 'optional'], ['initDataTypes', list(str), []], ['label', str, ''],
  ['persistentState', needs, 'optional'], ['sessionTypes', list(str)], ['videoCapabilities', list(capability), []]]);
/** What there is of what a page asks for, or nothing. */
function support(c) {
  const types = c.initDataTypes.filter((t) => TYPES.includes(t));
  if (c.initDataTypes.length && !types.length) return null;
  if (c.distinctiveIdentifier === 'required' || c.persistentState === 'required') return null;
  const sessions = c.sessionTypes ?? ['temporary'];
  if (sessions.some((s) => s !== 'temporary') || !c.audioCapabilities.length && !c.videoCapabilities.length) return null;
  const known = (l, kind) => l.filter((m) => m.contentType !== '' && m.robustness === '' && [null, 'cenc', 'cbcs', 'cbcs-1-9'].includes(m.encryptionScheme) && plays(m.contentType, kind));
  const video = known(c.videoCapabilities, 'video'), audio = known(c.audioCapabilities, 'audio');
  if (c.videoCapabilities.length && !video.length || c.audioCapabilities.length && !audio.length) return null;
  return { label: c.label, initDataTypes: types, audioCapabilities: audio, videoCapabilities: video, distinctiveIdentifier: 'not-allowed', persistentState: 'not-allowed', sessionTypes: sessions };
}

// ---- what files say of their keys -----------------------------------------

/** The names of the keys that initialization data asks for. Nothing if there
 * are none that this key system understands. */
function wanted(type, b) {
  const bad = () => new TypeError("Failed to execute 'generateRequest' on 'MediaKeySession': The initialization data is not valid.");
  if (b.length > MOST) throw bad();
  if (type === 'webm') { if (b.length > 512) throw bad(); return [hex(b)]; }
  if (type === 'keyids') {
    const o = parse(b);
    if (o === null || typeof o !== 'object' || !Array.isArray(o.kids) || !o.kids.length) throw bad();
    return o.kids.map((k) => { const id = decode(k); if (!id || !id.length || id.length > 512) throw bad(); return hex(id); });
  }
  const word = (i) => (b[i] << 24 | b[i + 1] << 16 | b[i + 2] << 8 | b[i + 3]) >>> 0;
  let found = null;
  for (let at = 0; at < b.length;) {
    const size = word(at);
    if (at + 32 > b.length || size < 32 || at + size > b.length || toText(b.subarray(at + 4, at + 8)) !== 'pssh') throw bad();
    if (found === null && b[at + 8] === 1 && hex(b.subarray(at + 12, at + 28)) === COMMON) {
      const n = word(at + 28);
      if (n > (size - 36) / 16) throw bad();
      found = [];
      for (let i = 0; i < n; i++) found.push(hex(b.subarray(at + 32 + i * 16, at + 48 + i * 16)));
    }
    at += size;
  }
  return found?.length ? found : null;
}
/** The keys in a response: pairs of names and values. */
function license(b) {
  const o = b.length <= MOST ? parse(b) : null;
  if (o === null || typeof o !== 'object' || !Array.isArray(o.keys)) return null;
  const all = [];
  for (const k of o.keys) {
    if (k === null || typeof k !== 'object' || k.kty !== 'oct') return null;
    const id = decode(k.kid), key = decode(k.k);
    if (!id?.length || key?.length !== 16) return null;
    all.push([hex(id), key]);
  }
  return all.length ? all : null;
}

// ---- keys and sessions ----------------------------------------------------

/** The elements that have keys, and the keys that elements have. */
const users = new WeakMap(), given = new Map();
/** Gives an element the keys that it may use now. */
const give = (e) => {
  const l = [];
  for (const s of given.get(e)?.sessions ?? []) for (const [id, k] of s.keys) if (k.status === 'usable') l.push(unhex(id), k.key);
  N.giveKeys(e, l);
};
const news = (m) => { const e = users.get(m); if (e) give(e); };
const ids = (s) => [...s.keys].sort((a, b) => a[0] < b[0] ? -1 : 1);
const invalid = (name, why) => error('InvalidStateError', `Failed to execute '${name}' on 'MediaKeySession': ${why}`);
const usable = (s, name) => { if (s.closing) throw invalid(name, 'The session is already closed.'); if (!s.callable) throw invalid(name, 'The session is not callable.'); };
const changed = (s) => { news(s.of); later(() => fire(s.self, 'keystatuseschange')); };

const { MediaKeySystemAccess, MediaKeys, MediaKeySession, MediaKeyStatusMap } = shapes(`
MediaKeyStatusMap | size has(1 get(1
MediaKeySession : EventTarget | sessionId expiration closed~ keyStatuses onkeystatuseschange! onmessage! generateRequest{2 load{1 update{1 close{0 remove{0
MediaKeys | createSession(0 getStatusForPolicy{0 setServerCertificate{1
MediaKeySystemAccess | keySystem getConfiguration(0 createMediaKeys{0`, {
  MediaKeyStatusMap: {
    size: (s) => s.of.keys.size,
    has: (s, id) => s.of.keys.has(hex(buffer(id, 'keyId'))),
    get: (s, id) => s.of.keys.get(hex(buffer(id, 'keyId')))?.status,
  },
  MediaKeySession: {
    closed: (s) => s.closed.promise,
    async generateRequest(s, type, data) {
      type = `${type}`;
      const b = buffer(data, 'initData');
      if (s.closing) throw invalid('generateRequest', 'The session is already closed.');
      if (s.used) throw invalid('generateRequest', 'The session is already initialized.');
      s.used = true;
      if (type === '') throw new TypeError("Failed to execute 'generateRequest' on 'MediaKeySession': The initDataType parameter is empty.");
      if (!b.length) throw new TypeError("Failed to execute 'generateRequest' on 'MediaKeySession': The initData parameter is empty.");
      if (!TYPES.includes(type)) throw error('NotSupportedError', `Failed to execute 'generateRequest' on 'MediaKeySession': The initialization data type '${type}' is not supported.`);
      await new Promise(later);
      const kids = wanted(type, b);
      if (!kids) throw error('NotSupportedError', "Failed to execute 'generateRequest' on 'MediaKeySession': The initialization data has nothing for this key system.");
      if (s.closing) throw invalid('generateRequest', 'The session is already closed.');
      s.sessionId = hex(uuid ? unhex(uuid().replaceAll('-', '')) : new Uint8Array(16)).toUpperCase();
      s.callable = true;
      const text = JSON.stringify({ kids: kids.map((k) => encode(unhex(k))), type: s.type }), message = new Uint8Array(text.length);
      for (let i = 0; i < message.length; i++) message[i] = text.charCodeAt(i);
      later(() => { if (!s.closing) fire(this, new MediaKeyMessageEvent('message', { messageType: 'license-request', message: message.buffer })); });
    },
    async load(s, id) {
      id = `${id}`;
      if (s.closing) throw invalid('load', 'The session is already closed.');
      if (s.used) throw invalid('load', 'The session is already initialized.');
      s.used = true;
      if (id === '') throw new TypeError("Failed to execute 'load' on 'MediaKeySession': The sessionId parameter is empty.");
      throw new TypeError("Failed to execute 'load' on 'MediaKeySession': The session type is not persistent.");
    },
    async update(s, response) {
      const b = buffer(response, 'response');
      usable(s, 'update');
      if (!b.length) throw new TypeError("Failed to execute 'update' on 'MediaKeySession': The response parameter is empty.");
      await new Promise(later);
      usable(s, 'update');
      const l = license(b);
      if (!l) throw new TypeError("Failed to execute 'update' on 'MediaKeySession': The response is not a valid license.");
      for (const [id, key] of l) s.keys.set(id, { key, status: 'usable' });
      changed(s);
    },
    async close(s) {
      if (s.closing) return;
      if (!s.callable) throw invalid('close', 'The session is not callable.');
      s.closing = true;
      await new Promise(later);
      const had = s.keys.size > 0;
      s.keys.clear();
      s.of.sessions.delete(s);
      s.closed.resolve('closed-by-application');
      if (had) changed(s);
    },
    async remove(s) {
      usable(s, 'remove');
      await new Promise(later);
      for (const k of s.keys.values()) k.status = 'released';
      if (s.keys.size) changed(s);
    },
  },
  MediaKeys: {
    createSession(s, type = 'temporary') {
      type = among(SESSIONS, 'MediaKeySessionType')(type);
      if (!s.config.sessionTypes.includes(type)) throw error('NotSupportedError', `Failed to execute 'createSession' on 'MediaKeys': The session type '${type}' is not supported.`);
      const m = { type, of: s, sessionId: '', expiration: NaN, closed: Promise.withResolvers(), used: false, callable: false, closing: false, keys: new Map(), self: null };
      m.keyStatuses = MediaKeyStatusMap({ of: m });
      s.sessions.add(m);
      return m.self = MediaKeySession(m);
    },
    async getStatusForPolicy(s, policy = undefined) {
      const p = read(policy, 'MediaKeysPolicy', [['minHdcpVersion', str]]);
      if (p.minHdcpVersion === undefined) throw new TypeError("Failed to execute 'getStatusForPolicy' on 'MediaKeys': No policy specified in MediaKeysPolicy.");
      // What pages have the keys of is protected from nobody.
      return 'usable';
    },
    async setServerCertificate(s, v) {
      if (!buffer(v, 'serverCertificate').length) throw new TypeError("Failed to execute 'setServerCertificate' on 'MediaKeys': The serverCertificate parameter is empty.");
      return false;
    },
  },
  MediaKeySystemAccess: {
    getConfiguration: (s) => structuredCopy(s.config),
    async createMediaKeys(s) {
      if (origin() === 'null') throw error('NotAllowedError', 'EME use is not allowed on unique origins.');
      const m = { config: s.config, sessions: new Set() };
      const o = MediaKeys(m);
      m.self = o;
      return o;
    },
  },
});
const structuredCopy = (v) => Array.isArray(v) ? v.map(structuredCopy) : v !== null && typeof v === 'object' ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, structuredCopy(x)])) : v;
pairs(MediaKeyStatusMap.cls, 'MediaKeyStatusMap', (o) => ids(MediaKeyStatusMap.of(o).of).map(([id, k]) => [unhex(id).buffer, k.status]));

out.request = async (system, configurations) => {
  system = `${system}`;
  const l = sequence(configurations).map(configuration);
  const no = (name, why) => error(name, `Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': ${why}`);
  if (!N.isActive()) throw no('InvalidStateError', 'The document is not fully active.');
  if (!N.allows('encrypted-media')) throw no('SecurityError', 'Encrypted media is disallowed by permissions policy.');
  if (system === '') throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The keySystem parameter is empty.");
  if (!l.length) throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The supportedConfigurations parameter is empty.");
  await new Promise(later);
  if (system !== CLEAR) throw no('NotSupportedError', 'Unsupported keySystem or supportedConfigurations.');
  for (const c of l) {
    const config = support(c);
    if (config) return MediaKeySystemAccess({ keySystem: system, config });
  }
  throw no('NotSupportedError', 'Unsupported keySystem or supportedConfigurations.');
};

// ---- elements -------------------------------------------------------------

const attaching = new WeakMap();
out.keysOf = (e) => given.get(e)?.self ?? null;
out.set = async (e, keys) => {
  if (keys !== null && !MediaKeys.is(keys)) throw new TypeError("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': parameter 1 is not of type 'MediaKeys'.");
  if (attaching.get(e)) throw error('InvalidStateError', "Failed to execute 'setMediaKeys' on 'HTMLMediaElement': Another request is in progress.");
  const m = keys === null ? undefined : MediaKeys.of(keys), old = given.get(e);
  if (old === m) return;
  attaching.set(e, true);
  try {
    await new Promise(later);
    const other = m && users.get(m);
    if (other && other !== e) throw new QuotaExceededError("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': The MediaKeys object is already in use by another media element.");
    if (old) users.delete(old);
    if (m) { users.set(m, e); given.set(e, m); } else given.delete(e);
    give(e);
  } finally { attaching.delete(e); }
};
/** An element plays something else now. */
out.again = (e) => { if (given.has(e)) give(e); };
return out;
})
