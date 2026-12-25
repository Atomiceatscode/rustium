(function (N, global, T) {
'use strict';
// What pages can know of the computer and have it do. This part only runs once
// a page uses something of it. `T` has what the other parts share.
const { Object, Reflect, Map, Set, WeakMap, TypeError, RangeError, SyntaxError, Promise, Event, EventTarget, Array, String, Number, Math, Date, JSON, Symbol, Uint8Array, BigInt, Blob, URL, AbortSignal,
  setTimeout, clearTimeout, queueMicrotask, secret, SECRET, expose, extend, error, need, dictionary, call, sequence, usv, isView, abortSignal, captureSinks, newId, origin, consent, permissionsSeen, askFor, pairs, single, constants,
  navigator, clipboard, isElement, baseURL, atob, btoa, DOMParser, isMedia, DOMException } = T;
const out = {}, callable = (f) => typeof f === 'function';
const illegal = () => new TypeError('Illegal invocation');
const secure = global.isSecureContext;

// ---- making classes ------------------------------------------------------

const dbl = (v) => { v = +v; if (v - v !== 0) throw new TypeError('The provided double value is non-finite.'); return v; };
const flt = (v) => Math.fround(dbl(v));
const str = (v) => `${v}`, flag = (v) => !!v, any = (v) => v, uint = (v) => v >>> 0, int = (v) => v | 0;
const orNull = (to) => (v) => v === null ? null : to(v);
const among = (list, what) => (v) => { v = `${v}`; if (!list.includes(v)) throw new TypeError(`The provided value '${v}' is not a valid enum value of type ${what}.`); return v; };
const REQUIRED = {};
/** What a dictionary has, in the order of `members`: name, conversion, and
 * what is there otherwise. */
function read(v, what, members) {
  v = dictionary(v, what);
  const d = {};
  for (const [k, to, other] of members) {
    const x = v[k];
    if (x !== undefined) d[k] = to(x);
    else if (other === REQUIRED) throw new TypeError(`Failed to read the '${k}' property from '${what}': Required member is undefined.`);
    else if (other !== undefined) d[k] = other;
  }
  return d;
}
/** Adds attributes that only tell what `kept` has for an object. */
function attributes(cls, kept, keys) {
  for (const k of keys) extend(cls.prototype, { get [k]() { const d = kept.get(this); if (!d) throw illegal(); return d[k]; } });
}
const plainJSON = (v) => v !== null && typeof v === 'object' && callable(v.toJSON) ? v.toJSON() : v;
/** A class of objects that pages cannot make. Returns what makes them. */
function plain(name, keys, { base = null, json = false, scope = true } = {}) {
  const kept = new WeakMap();
  const C = base ? { [name]: class extends base { constructor(key = 0) { secret(key); super(SECRET); } } }[name] : { [name]: class { constructor(key = 0) { secret(key); } } }[name];
  attributes(C, kept, keys);
  if (json) extend(C.prototype, { toJSON() { const d = kept.get(this); if (!d) throw illegal(); const o = {}; for (const k of keys) o[k] = plainJSON(d[k]); return o; } });
  if (scope) expose(name, C);
  const make = (d) => { const o = new C(SECRET); kept.set(o, d); return o; };
  make.cls = C; make.kept = kept;
  return make;
}
/** A class of events with some more attributes. */
function event(name, members, Base = Event, alias = undefined) {
  const kept = new WeakMap(), must = members.some((m) => m[2] === REQUIRED);
  const C = { [name]: class extends Base {
    constructor(type, init) {
      if (arguments.length < (must ? 2 : 1)) throw new TypeError(`Failed to construct '${name}': ${must ? '2 arguments' : '1 argument'} required, but only ${arguments.length} present.`);
      super(type, init);
      kept.set(this, read(init, `${name}Init`, members));
    }
  } }[name];
  Object.defineProperty(C, 'length', { value: must ? 2 : 1, configurable: true });
  attributes(C, kept, members.map((m) => m[0]));
  expose(name, C, alias ? { alias: [alias] } : {});
  return C;
}
const fire = (target, e) => N.fire(target, e);
const inactive = () => !N.isActive();
const gone = () => error('InvalidStateError', 'The document is not fully active.');
const frozen = (l) => Object.freeze([...l]);

// ---- network, battery ----------------------------------------------------

class NetworkInformation extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  get effectiveType() { return '4g'; } get rtt() { return 50; } get downlink() { return 10; } get saveData() { return false; }
}
N.handlers(NetworkInformation.prototype, ['change']);
expose('NetworkInformation', NetworkInformation);
out.connection = single(NetworkInformation, new NetworkInformation(SECRET));

if (secure) {
  let last = null, battery = null;
  const look = () => {
    const b = N.battery();
    return !b ? { charging: true, chargingTime: 0, dischargingTime: Infinity, level: 1, none: true }
      : { charging: b[0], chargingTime: b[0] && b[1] === 1 ? 0 : Infinity, dischargingTime: b[0] ? Infinity : b[2] ?? Infinity, level: b[1] };
  };
  class BatteryManager extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    get charging() { return last.charging; } get chargingTime() { return last.chargingTime; } get dischargingTime() { return last.dischargingTime; } get level() { return last.level; }
  }
  N.handlers(BatteryManager.prototype, ['chargingchange', 'chargingtimechange', 'dischargingtimechange', 'levelchange']);
  expose('BatteryManager', BatteryManager);
  const watch = () => setTimeout(() => {
    const before = last;
    last = look();
    for (const k of ['charging', 'chargingTime', 'dischargingTime', 'level']) if (before[k] !== last[k]) fire(battery, `${k.toLowerCase()}change`);
    watch();
  }, 15000);
  out.getBattery = async () => {
    if (inactive()) throw gone();
    if (!battery) { last = look(); battery = single(BatteryManager, new BatteryManager(SECRET)); if (!last.none) watch(); }
    return battery;
  };
}

// ---- gamepads (https://w3c.github.io/gamepad/) ---------------------------

{
  const button = plain('GamepadButton', ['pressed', 'touched', 'value']);
  const pad = plain('Gamepad', ['id', 'index', 'connected', 'timestamp', 'mapping', 'axes', 'buttons', 'vibrationActuator']);
  const EFFECTS = ['dual-rumble', 'trigger-rumble'], motors = new WeakMap();
  class GamepadHapticActuator {
    constructor(key = 0, i) { secret(key); motors.set(this, { i, timer: 0, done: null, effects: Object.freeze(['dual-rumble']) }); }
    get effects() { const m = motors.get(this); if (!m) throw illegal(); return m.effects; }
    get type() { if (!motors.has(this)) throw illegal(); return 'dual-rumble'; }
    async playEffect(type, params = undefined) {
      const m = motors.get(this);
      if (!m) throw illegal();
      need(arguments, 1, 'playEffect', 'GamepadHapticActuator');
      type = among(EFFECTS, 'GamepadHapticEffectType')(type);
      const p = read(params, 'GamepadEffectParameters', [['duration', dbl, 0], ['leftTrigger', dbl, 0], ['rightTrigger', dbl, 0], ['startDelay', dbl, 0], ['strongMagnitude', dbl, 0], ['weakMagnitude', dbl, 0]]);
      if (p.duration < 0 || p.startDelay < 0 || p.duration + p.startDelay > 5000 || ['strongMagnitude', 'weakMagnitude', 'leftTrigger', 'rightTrigger'].some((k) => p[k] < 0 || p[k] > 1)) return 'invalid-parameter';
      if (type !== 'dual-rumble') return 'not-supported';
      stop(m, 'preempted');
      return new Promise((ok) => {
        m.done = ok;
        m.timer = setTimeout(() => { N.rumble(m.i, p.strongMagnitude, p.weakMagnitude); m.timer = setTimeout(() => stop(m, 'complete'), p.duration); }, p.startDelay);
      });
    }
    async reset() { const m = motors.get(this); if (!m) throw illegal(); stop(m, 'preempted'); return 'complete'; }
  }
  const stop = (m, how) => { if (!m.done) return; clearTimeout(m.timer); N.rumble(m.i, 0, 0); m.done(how); m.done = null; };
  expose('GamepadHapticActuator', GamepadHapticActuator);
  const GamepadEvent = event('GamepadEvent', [['gamepad', orNull((v) => { if (!pad.kept.has(v)) throw new TypeError("Failed to read the 'gamepad' property from 'GamepadEventInit': Failed to convert value to 'Gamepad'."); return v; }), null]]);
  const seen = [null, null, null, null], used = [false, false, false, false], actuators = [];
  let begun = false;
  const make = (i, l, connected, timestamp) => pad({
    id: 'Xbox 360 Controller (XInput STANDARD GAMEPAD)', index: i, connected, timestamp, mapping: 'standard', axes: frozen(l.slice(17)),
    buttons: frozen(l.slice(0, 17).map((value) => button({ pressed: value > 0.1, touched: value > 0, value }))), vibrationActuator: actuators[i] ??= new GamepadHapticActuator(SECRET, i),
  });
  // Pages only learn of one after something was pressed on it.
  const look = () => {
    N.pads().forEach((l, i) => {
      const before = seen[i];
      if (!l) { if (before) { seen[i] = null; used[i] = false; fire(global, new GamepadEvent('gamepaddisconnected', { gamepad: make(i, before.l, false, N.now()) })); } return; }
      if (!used[i] && !l.some((v, k) => k < 17 ? v > 0.1 : Math.abs(v) > 0.5)) return;
      const same = before && before.l.every((v, k) => v === l[k]);
      if (!same) { const at = N.now(); seen[i] = { l, at, o: make(i, l, true, at) }; }
      if (!used[i]) { used[i] = true; fire(global, new GamepadEvent('gamepadconnected', { gamepad: seen[i].o })); }
    });
  };
  const poll = () => { if (inactive()) return; look(); setTimeout(poll, seen.some((s) => s) ? 50 : 500); };
  out.watchPads = () => { if (!begun) { begun = true; setTimeout(poll, 100); } };
  out.getGamepads = () => { if (inactive()) return []; out.watchPads(); look(); return Array.from({ length: 8 }, (_, i) => seen[i]?.o ?? null); };
}

// ---- keeping the screen on, idleness -------------------------------------

if (secure) {
  const held = new WeakMap(), all = new Set();
  class WakeLockSentinel extends EventTarget {
    constructor(key = 0) { secret(key); super(); held.set(this, { released: false }); }
    get released() { return state(this).released; }
    get type() { state(this); return 'screen'; }
    async release() { state(this); letGo(this); }
  }
  const state = (o) => { const s = held.get(o); if (!s) throw illegal(); return s; };
  const letGo = (o) => { const s = held.get(o); if (s.released) return; s.released = true; all.delete(o); N.keepAwake(false); fire(o, 'release'); };
  N.handlers(WakeLockSentinel.prototype, ['release']);
  expose('WakeLockSentinel', WakeLockSentinel);
  let one;
  class WakeLock {
    constructor(key = 0) { secret(key); }
    async request(type = 'screen') {
      if (this !== one) throw illegal();
      among(['screen'], 'WakeLockType')(type);
      if (inactive()) throw error('NotAllowedError', "Failed to execute 'request' on 'WakeLock': The document is not active");
      if (!N.allows('screen-wake-lock')) throw error('NotAllowedError', "Failed to execute 'request' on 'WakeLock': Access to Screen Wake Lock features is disallowed by permissions policy");
      if (global.document.hidden) throw error('NotAllowedError', "Failed to execute 'request' on 'WakeLock': The requesting page is not visible");
      if (consent['screen-wake-lock'] === 'denied') throw error('NotAllowedError', "Failed to execute 'request' on 'WakeLock': Wake Lock permission request denied");
      await new Promise((f) => setTimeout(f));
      if (inactive() || global.document.hidden) throw error('NotAllowedError', "Failed to execute 'request' on 'WakeLock': The requesting page is not visible");
      N.keepAwake(true);
      const o = new WakeLockSentinel(SECRET);
      if (!all.size) global.document.addEventListener('visibilitychange', () => { if (global.document.hidden) for (const o of [...all]) letGo(o); });
      all.add(o);
      return o;
    }
  }
  Object.defineProperty(WakeLock.prototype.request, 'length', { value: 0, configurable: true });
  expose('WakeLock', WakeLock);
  out.wakeLock = one = new WakeLock(SECRET);

  const idle = new WeakMap();
  const idles = (o) => { const s = idle.get(o); if (!s) throw illegal(); return s; };
  class IdleDetector extends EventTarget {
    constructor() { super(); idle.set(this, { user: null, screen: null, on: 0 }); }
    get userState() { return idles(this).user; }
    get screenState() { return idles(this).screen; }
    static async requestPermission() {
      if (!N.activation() || N.activation() < 2) throw error('NotAllowedError', "Failed to execute 'requestPermission' on 'IdleDetector': Must be handling a user gesture to show a permission request.");
      return await askFor(['idle-detection'], 'wants to know when you are using this device') ? 'granted' : 'denied';
    }
    async start(options = undefined) {
      const s = idles(this), o = read(options, 'IdleOptions', [['signal', (v) => { if (!(v instanceof AbortSignal)) throw new TypeError("Failed to convert value to 'AbortSignal'."); return v; }], ['threshold', (v) => { v = dbl(v); if (v < 0) throw new TypeError('Value is outside the range.'); return v; }, 60000]]);
      if (inactive()) throw error('InvalidStateError', 'Execution context is detached.');
      if (!N.allows('idle-detection')) throw error('NotAllowedError', "Failed to execute 'start' on 'IdleDetector': Access to the feature \"idle-detection\" is disallowed by permissions policy.");
      if (o.threshold < 60000) throw new TypeError("Failed to execute 'start' on 'IdleDetector': Minimum threshold is 1 minute.");
      if (o.signal?.aborted) throw o.signal.reason;
      if (s.on) throw error('InvalidStateError', "Failed to execute 'start' on 'IdleDetector': Idle detector is already started.");
      if (consent['idle-detection'] !== 'granted') throw error('NotAllowedError', "Failed to execute 'start' on 'IdleDetector': Idle detection permission denied");
      const run = s.on = newId();
      const look = () => {
        if (s.on !== run || inactive()) return;
        const [ms, locked] = N.idleFor(), user = ms >= o.threshold ? 'idle' : 'active', screen = locked ? 'locked' : 'unlocked';
        const changed = s.user !== user || s.screen !== screen;
        s.user = user; s.screen = screen;
        if (changed) fire(this, 'change');
        setTimeout(look, 1000);
      };
      if (o.signal) o.signal.addEventListener('abort', () => { s.on = 0; s.user = s.screen = null; }, { once: true });
      setTimeout(look);
    }
  }
  Object.defineProperty(IdleDetector.prototype.start, 'length', { value: 0, configurable: true });
  N.handlers(IdleDetector.prototype, ['change']);
  expose('IdleDetector', IdleDetector);

  class DevicePosture extends EventTarget { constructor(key = 0) { secret(key); super(); } get type() { return 'continuous'; } }
  N.handlers(DevicePosture.prototype, ['change']);
  expose('DevicePosture', DevicePosture);
  out.devicePosture = single(DevicePosture, new DevicePosture(SECRET));
}

// ---- media session (https://w3c.github.io/mediasession/) -----------------

{
  const URLS = (v) => { const u = URL.parse(usv(v), baseURL()); if (!u) throw new TypeError(`Failed to read the 'src' property from 'MediaImage': '${v}' can't be resolved to a valid URL.`); return u.href; };
  const images = (v) => frozen(sequence(v, 'artwork').map((i) => {
    if (i === null || typeof i !== 'object') throw new TypeError("The provided value is not of type 'MediaImage'.");
    const d = read(i, 'MediaImage', [['sizes', str, ''], ['src', URLS, REQUIRED], ['type', str, '']]);
    return Object.freeze({ src: d.src, sizes: d.sizes, type: d.type });
  }));
  const chapter = plain('ChapterInformation', ['title', 'startTime', 'artwork']);
  const kept = new WeakMap(), data = (o) => { const d = kept.get(o); if (!d) throw illegal(); return d; };
  class MediaMetadata {
    constructor(init = undefined) {
      kept.set(this, read(init, 'MediaMetadataInit', [['album', str, ''], ['artist', str, ''], ['artwork', images, frozen([])],
        ['chapterInfo', (v) => frozen(sequence(v, 'chapterInfo').map((c) => chapter(read(c, 'ChapterInformationInit', [['artwork', images, frozen([])], ['startTime', dbl, 0], ['title', str, '']])))), frozen([])], ['title', str, '']]));
    }
    get title() { return data(this).title; } set title(v) { data(this).title = `${v}`; }
    get artist() { return data(this).artist; } set artist(v) { data(this).artist = `${v}`; }
    get album() { return data(this).album; } set album(v) { data(this).album = `${v}`; }
    get artwork() { return data(this).artwork; } set artwork(v) { data(this).artwork = images(v); }
    get chapterInfo() { return data(this).chapterInfo; }
  }
  Object.defineProperty(MediaMetadata, 'length', { value: 0, configurable: true });
  expose('MediaMetadata', MediaMetadata);
  const ACTIONS = ['play', 'pause', 'previoustrack', 'nexttrack', 'seekbackward', 'seekforward', 'skipad', 'stop', 'seekto', 'togglemicrophone', 'togglecamera', 'hangup', 'previousslide', 'nextslide', 'enterpictureinpicture', 'voiceactivity', 'togglescreenshare'];
  const actions = new Map();
  let metadata = null, playback = 'none', one;
  const mine = (o) => { if (o !== one) throw illegal(); };
  class MediaSession {
    constructor(key = 0) { secret(key); }
    get metadata() { mine(this); return metadata; }
    set metadata(v) { mine(this); if (v !== null && v !== undefined && !kept.has(v)) throw new TypeError("Failed to set the 'metadata' property on 'MediaSession': Failed to convert value to 'MediaMetadata'."); metadata = v ?? null; }
    get playbackState() { mine(this); return playback; }
    set playbackState(v) { mine(this); v = `${v}`; if (['none', 'paused', 'playing'].includes(v)) playback = v; }
    setActionHandler(action, handler) {
      mine(this); need(arguments, 2, 'setActionHandler', 'MediaSession');
      action = among(ACTIONS, 'MediaSessionAction')(action);
      if (handler === null || handler === undefined) actions.delete(action);
      else if (callable(handler)) actions.set(action, handler);
      else throw new TypeError("Failed to execute 'setActionHandler' on 'MediaSession': parameter 2 is not of type 'Function'.");
    }
    setPositionState(state = undefined) {
      mine(this);
      const s = read(state, 'MediaPositionState', [['duration', (v) => +v], ['playbackRate', dbl], ['position', dbl]]);
      if (!('duration' in s) && !('playbackRate' in s) && !('position' in s)) return;
      const bad = (t) => { throw new TypeError(`Failed to execute 'setPositionState' on 'MediaSession': ${t}`); };
      if (!('duration' in s)) bad('The duration must be provided.');
      if (s.duration !== s.duration) bad('The provided duration cannot be NaN.');
      if (s.duration < 0) bad('The provided duration cannot be less than zero.');
      if (s.position < 0) bad('The provided position cannot be less than zero.');
      if (s.position > s.duration) bad('The provided position cannot be greater than the duration.');
      if (s.playbackRate === 0) bad('The provided playbackRate cannot be equal to zero.');
    }
    async setMicrophoneActive(active) { mine(this); need(arguments, 1, 'setMicrophoneActive', 'MediaSession'); }
    async setCameraActive(active) { mine(this); need(arguments, 1, 'setCameraActive', 'MediaSession'); }
  }
  Object.defineProperty(MediaSession.prototype.setPositionState, 'length', { value: 0, configurable: true });
  expose('MediaSession', MediaSession);
  out.mediaSession = one = new MediaSession(SECRET);
  /** Has a page act on a key of the keyboard. False if it does not want to. */
  out.mediaKey = (action) => { const f = actions.get(action); if (f) call(f, one, { action }); return !!f; };
}

// ---- location (https://w3c.github.io/geolocation/) -----------------------

{
  const COORDS = ['accuracy', 'latitude', 'longitude', 'altitude', 'altitudeAccuracy', 'heading', 'speed'];
  const coords = plain('GeolocationCoordinates', COORDS, { json: true }), position = plain('GeolocationPosition', ['coords', 'timestamp'], { json: true });
  const failure = plain('GeolocationPositionError', ['code', 'message']);
  constants(failure.cls, { PERMISSION_DENIED: 1, POSITION_UNAVAILABLE: 2, TIMEOUT: 3 });
  const watches = new Map();
  let watched = 0, cached = null, one;
  const locate = (exact) => new Promise((ok) => {
    const id = newId();
    captureSinks.set(id, () => { captureSinks.delete(id); ok(N.located(id)); });
    N.locate(id, exact);
  });
  const clamp = (v) => { v = +v; return v !== v || v <= 0 ? 0 : v >= 0xffffffff ? 0xffffffff : Math.round(v); };
  function begin(o, args, method) {
    if (o !== one) throw illegal();
    need(args, 1, method, 'Geolocation');
    const [ok, bad = null] = args;
    if (!callable(ok)) throw new TypeError(`Failed to execute '${method}' on 'Geolocation': parameter 1 is not of type 'Function'.`);
    if (bad !== null && !callable(bad)) throw new TypeError(`Failed to execute '${method}' on 'Geolocation': parameter 2 is not of type 'Function'.`);
    const options = read(args[2], 'PositionOptions', [['enableHighAccuracy', flag, false], ['maximumAge', clamp, 0], ['timeout', clamp, 0xffffffff]]);
    return { ok, bad, options, over: false, first: true };
  }
  const fail = (r, code, message) => { if (r.bad) call(r.bad, undefined, failure({ code, message })); };
  /** Asks once for somebody. */
  async function run(r) {
    if (inactive()) { setTimeout(() => fail(r, 2, 'Document is not fully active.')); return false; }
    if (!secure) { queueMicrotask(() => fail(r, 1, 'Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).')); return false; }
    if (!N.allows('geolocation')) { queueMicrotask(() => fail(r, 1, 'Geolocation has been disabled in this document by permissions policy.')); return false; }
    if (!await askFor(['geolocation'], 'wants to know where you are')) { if (!r.over) fail(r, 1, 'User denied Geolocation'); return false; }
    if (r.over) return false;
    if (r.first && cached && r.options.maximumAge > 0 && Date.now() - cached.timestamp <= r.options.maximumAge) { r.first = false; call(r.ok, undefined, cached); return true; }
    if (r.options.timeout === 0) { fail(r, 3, 'Timeout expired'); return true; }
    let timer = 0;
    const late = new Promise((f) => { if (r.options.timeout < 0x7fffffff) timer = setTimeout(f, r.options.timeout, 'late'); });
    const l = await Promise.race([locate(r.options.enableHighAccuracy), late]);
    clearTimeout(timer);
    if (r.over || inactive()) return false;
    if (l === 'late') { fail(r, 3, 'Timeout expired'); return true; }
    if (l === true) { fail(r, 1, 'User denied Geolocation'); return false; }
    if (l === false) { fail(r, 2, 'Failed to query location from network service.'); return true; }
    const [latitude, longitude, accuracy, altitude, altitudeAccuracy, heading, speed] = l;
    const still = r.last && ['latitude', 'longitude'].every((k) => r.last.coords[k] === (k === 'latitude' ? latitude : longitude));
    cached = position({ coords: coords({ accuracy, latitude, longitude, altitude, altitudeAccuracy, heading, speed }), timestamp: Date.now() });
    r.first = false;
    if (!still) { r.last = cached; call(r.ok, undefined, cached); }
    return true;
  }
  class Geolocation {
    constructor(key = 0) { secret(key); }
    getCurrentPosition(successCallback, errorCallback = null, options = undefined) { run(begin(this, arguments, 'getCurrentPosition')); }
    watchPosition(successCallback, errorCallback = null, options = undefined) {
      const r = begin(this, arguments, 'watchPosition'), id = ++watched;
      watches.set(id, r);
      const again = async () => { if (await run(r) && !r.over) setTimeout(again, 5000); };
      again();
      return id;
    }
    clearWatch(watchId) { if (this !== one) throw illegal(); need(arguments, 1, 'clearWatch', 'Geolocation'); const r = watches.get(watchId | 0); if (r) { r.over = true; watches.delete(watchId | 0); } }
  }
  expose('Geolocation', Geolocation);
  out.geolocation = one = new Geolocation(SECRET);
}

// ---- plugins, of which there are none ------------------------------------

{
  const list = (name, item) => {
    const C = { [name]: class {
      constructor(key = 0) { secret(key); }
      get length() { return 0; }
      item(index) { need(arguments, 1, 'item', name); return null; }
      namedItem(n) { need(arguments, 1, 'namedItem', name); return null; }
    } }[name];
    Object.defineProperty(C.prototype, Symbol.iterator, { value: Array.prototype[Symbol.iterator], writable: true, configurable: true });
    return C;
  };
  const Plugins = list('PluginArray');
  extend(Plugins.prototype, { refresh() {} });
  expose('PluginArray', Plugins);
  const Mimes = list('MimeTypeArray');
  expose('MimeTypeArray', Mimes);
  plain('MimeType', ['type', 'suffixes', 'description', 'enabledPlugin']);
  const Plugin = list('Plugin');
  for (const k of ['name', 'filename', 'description']) extend(Plugin.prototype, { get [k]() { throw illegal(); } });
  expose('Plugin', Plugin);
  out.plugins = single(Plugins, new Plugins(SECRET));
  out.mimeTypes = single(Mimes, new Mimes(SECRET));
}

// ---- speech (https://webaudio.github.io/web-speech-api/) -----------------

{
  const voice = plain('SpeechSynthesisVoice', ['voiceURI', 'name', 'lang', 'localService', 'default']);
  let voices = null, one, current = null, paused = false;
  const queue = [], ids = new WeakMap();
  const all = () => {
    if (!voices) {
      voices = [];
      const l = N.voices();
      for (let i = 0; i < l.length; i += 2) voices.push(voice({ voiceURI: l[i], name: l[i], lang: l[i + 1], localService: true, default: i === 0 }));
    }
    return voices;
  };
  const kept = new WeakMap(), data = (o) => { const d = kept.get(o); if (!d) throw illegal(); return d; };
  const between = (a, b) => (v) => Math.min(b, Math.max(a, flt(v)));
  class SpeechSynthesisUtterance extends EventTarget {
    constructor(text = undefined) { super(); kept.set(this, { text: text === undefined ? '' : `${text}`, lang: '', voice: null, volume: 1, rate: 1, pitch: 1 }); }
  }
  Object.defineProperty(SpeechSynthesisUtterance, 'length', { value: 0, configurable: true });
  const TO = { text: str, lang: str, voice: orNull((v) => { if (v === undefined) return null; if (!voice.kept.has(v)) throw new TypeError("Failed to set the 'voice' property on 'SpeechSynthesisUtterance': Failed to convert value to 'SpeechSynthesisVoice'."); return v; }), volume: between(0, 1), rate: between(0.1, 10), pitch: between(0, 2) };
  for (const k in TO) extend(SpeechSynthesisUtterance.prototype, { get [k]() { return data(this)[k]; }, set [k](v) { data(this)[k] = TO[k](v); } });
  N.handlers(SpeechSynthesisUtterance.prototype, ['start', 'end', 'error', 'pause', 'resume', 'mark', 'boundary']);
  expose('SpeechSynthesisUtterance', SpeechSynthesisUtterance);
  const SpeechEvent = event('SpeechSynthesisEvent', [['charIndex', uint, 0], ['charLength', uint, 0], ['elapsedTime', flt, 0], ['name', str, ''],
    ['utterance', (v) => { if (!kept.has(v)) throw new TypeError("Failed to read the 'utterance' property from 'SpeechSynthesisEventInit': Failed to convert value to 'SpeechSynthesisUtterance'."); return v; }, REQUIRED]]);
  const SpeechError = event('SpeechSynthesisErrorEvent', [['error', among(['canceled', 'interrupted', 'audio-busy', 'audio-hardware', 'network', 'synthesis-unavailable', 'synthesis-failed', 'language-unavailable', 'voice-unavailable', 'text-too-long', 'invalid-argument', 'not-allowed'], 'SpeechSynthesisErrorCode'), REQUIRED]], SpeechEvent);
  const tell = (c, type, more = {}) => fire(c.u, new SpeechEvent(type, { utterance: c.u, charIndex: c.at, elapsedTime: Math.max(0, (N.now() - c.began) / 1000) || 0, ...more }));
  const refuse = (u, why, c = { at: 0, began: N.now() }) => fire(u, new SpeechError('error', { utterance: u, error: why, charIndex: c.at, elapsedTime: Math.max(0, (N.now() - c.began) / 1000) || 0 }));
  function next() {
    if (current || paused || !queue.length) return;
    const u = queue.shift(), d = data(u), id = newId(), c = current = { u, id, at: 0, began: N.now() };
    const lang = d.lang.toLowerCase(), v = d.voice ?? (lang ? all().find((v) => v.lang.toLowerCase() === lang) ?? all().find((v) => v.lang.toLowerCase().split('-')[0] === lang.split('-')[0]) : null) ?? all()[0];
    captureSinks.set(id, () => {
      const l = N.spoken(id);
      for (let i = 0; i < l.length && current === c; i += 3) {
        if (l[i] === 0) { c.began = N.now(); tell(c, 'start'); }
        else if (l[i] === 1) { c.at = l[i + 1]; tell(c, 'boundary', { charLength: l[i + 2], name: 'word' }); }
        else { captureSinks.delete(id); current = null; c.at = l[i] === 2 ? d.text.length : c.at; if (l[i] === 2) tell(c, 'end'); else refuse(u, 'synthesis-failed', c); next(); }
      }
    });
    N.speak(id, d.text, v ? v.name : '', Math.round(10 * Math.log(Math.min(3, Math.max(1 / 3, d.rate))) / Math.log(3)), Math.round((d.pitch - 1) * 10), Math.round(d.volume * 100));
  }
  const mine = (o) => { if (o !== one) throw illegal(); };
  class SpeechSynthesis extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    get pending() { mine(this); return queue.length > 0; }
    get speaking() { mine(this); return !!current; }
    get paused() { mine(this); return paused; }
    speak(utterance) {
      mine(this); need(arguments, 1, 'speak', 'SpeechSynthesis');
      if (!kept.has(utterance)) throw new TypeError("Failed to execute 'speak' on 'SpeechSynthesis': parameter 1 is not of type 'SpeechSynthesisUtterance'.");
      if (!N.activation()) { setTimeout(() => refuse(utterance, 'not-allowed')); return; }
      queue.push(utterance);
      next();
    }
    cancel() {
      mine(this);
      const c = current, l = queue.splice(0);
      current = null;
      if (c) { captureSinks.delete(c.id); N.speechTell(c.id, 0); }
      if (c || l.length) setTimeout(() => { if (c) refuse(c.u, 'interrupted', c); for (const u of l) refuse(u, 'canceled'); });
    }
    pause() { mine(this); if (paused) return; paused = true; const c = current; if (c) { N.speechTell(c.id, 1); setTimeout(() => tell(c, 'pause')); } }
    resume() { mine(this); if (!paused) return; paused = false; const c = current; if (c) { N.speechTell(c.id, 2); setTimeout(() => tell(c, 'resume')); } else next(); }
    getVoices() { mine(this); return [...all()]; }
  }
  N.handlers(SpeechSynthesis.prototype, ['voiceschanged']);
  expose('SpeechSynthesis', SpeechSynthesis);
  out.speechSynthesis = one = new SpeechSynthesis(SECRET);

  // Nothing here understands speech, which pages are told when they start.
  const grammars = new WeakMap(), grammar = new WeakMap();
  class SpeechGrammar {
    constructor() { grammar.set(this, { src: '', weight: 1 }); }
    get src() { return grammar.get(this).src; } set src(v) { grammar.get(this).src = `${v}`; }
    get weight() { return grammar.get(this).weight; } set weight(v) { grammar.get(this).weight = flt(v); }
  }
  expose('SpeechGrammar', SpeechGrammar, { alias: ['webkitSpeechGrammar'] });
  const add = (l, src, weight) => { const g = new SpeechGrammar(); g.src = src; g.weight = weight; l.push(g); };
  class SpeechGrammarList {
    constructor() { const l = []; grammars.set(this, l); const p = new Proxy(this, { get: (t, k) => typeof k === 'string' && /^\d+$/.test(k) ? l[k] : Reflect.get(t, k, t), has: (t, k) => typeof k === 'string' && /^\d+$/.test(k) ? k < l.length : Reflect.has(t, k) }); grammars.set(p, l); return p; }
    get length() { return grammars.get(this).length; }
    item(index) { need(arguments, 1, 'item', 'SpeechGrammarList'); return lists(this)[index >>> 0] ?? null; }
    addFromUri(src, weight = 1) { need(arguments, 1, 'addFromUri', 'SpeechGrammarList'); const u = URL.parse(`${src}`, baseURL()); if (!u) throw error('SyntaxError', 'The URL is invalid.'); add(lists(this), u.href, weight); }
    addFromString(string, weight = 1) { need(arguments, 1, 'addFromString', 'SpeechGrammarList'); add(lists(this), `data:application/xml,${encodeURIComponent(`${string}`)}`, weight); }
  }
  const { Proxy, encodeURIComponent } = global;
  const lists = (o) => { const l = grammars.get(o); if (!l) throw illegal(); return l; };
  for (const k of ['item', 'addFromUri', 'addFromString']) Object.defineProperty(SpeechGrammarList.prototype[k], 'length', { value: 1, configurable: true });
  expose('SpeechGrammarList', SpeechGrammarList, { alias: ['webkitSpeechGrammarList'] });
  const phrase = new WeakMap();
  class SpeechRecognitionPhrase {
    constructor(text, boost = 1) {
      if (!arguments.length) throw new TypeError("Failed to construct 'SpeechRecognitionPhrase': 1 argument required, but only 0 present.");
      boost = flt(boost);
      if (`${text}` === '' || boost < 0 || boost > 10) throw error('SyntaxError', "Failed to construct 'SpeechRecognitionPhrase': The phrase or its boost is not valid.");
      phrase.set(this, { phrase: `${text}`, boost });
    }
  }
  attributes(SpeechRecognitionPhrase, phrase, ['phrase', 'boost']);
  if (secure) expose('SpeechRecognitionPhrase', SpeechRecognitionPhrase);
  const RecognitionError = event('SpeechRecognitionErrorEvent', [['error', among(['no-speech', 'aborted', 'audio-capture', 'network', 'not-allowed', 'service-not-allowed', 'bad-grammar', 'language-not-supported', 'phrases-not-supported'], 'SpeechRecognitionErrorCode'), REQUIRED], ['message', str, '']], Event, 'webkitSpeechRecognitionError');
  event('SpeechRecognitionEvent', [['resultIndex', uint, 0], ['results', any, null]], Event, 'webkitSpeechRecognitionEvent');
  const work = new WeakMap(), works = (o) => { const s = work.get(o); if (!s) throw illegal(); return s; };
  class SpeechRecognition extends EventTarget {
    constructor() { super(); work.set(this, { grammars: new SpeechGrammarList(), lang: '', continuous: false, interimResults: false, maxAlternatives: 1, processLocally: false, quality: 'command', unspokenPunctuation: false, phrases: [], on: false }); }
    get phrases() { return works(this).phrases; } set phrases(v) { works(this).phrases = sequence(v, 'phrases'); }
    start() {
      const s = works(this);
      if (inactive()) throw error('InvalidStateError', "Failed to execute 'start' on 'SpeechRecognition': cannot start in a detached document.");
      if (s.on) throw error('InvalidStateError', "Failed to execute 'start' on 'SpeechRecognition': recognition has already started.");
      s.on = true;
      setTimeout(() => {
        if (!s.on) return;
        fire(this, new RecognitionError('error', { error: consent.microphone === 'denied' ? 'not-allowed' : 'service-not-allowed', message: '' }));
        s.on = false; fire(this, 'end');
      });
    }
    stop() { works(this); }
    abort() { const s = works(this); if (!s.on) return; s.on = false; setTimeout(() => { fire(this, new RecognitionError('error', { error: 'aborted', message: '' })); fire(this, 'end'); }); }
    static async available(options) { need(arguments, 1, 'available', 'SpeechRecognition'); languages(options); if (inactive()) throw error('InvalidStateError', 'The document is not active.'); return 'unavailable'; }
    static async install(options) { need(arguments, 1, 'install', 'SpeechRecognition'); languages(options); if (inactive()) throw error('InvalidStateError', 'The document is not active.'); return false; }
  }
  const languages = (o) => { for (const l of read(o, 'SpeechRecognitionOptions', [['langs', (v) => sequence(v, 'langs').map(str), REQUIRED]]).langs) { try { global.Intl.getCanonicalLocales(l); } catch { throw error('SyntaxError', `'${l}' is not a valid BCP-47 language tag.`); } } };
  const SET = { grammars: any, lang: str, continuous: flag, interimResults: flag, maxAlternatives: uint, processLocally: flag, unspokenPunctuation: flag, quality: str };
  for (const k in SET) extend(SpeechRecognition.prototype, { get [k]() { return works(this)[k]; }, set [k](v) { works(this)[k] = SET[k](v); } });
  N.handlers(SpeechRecognition.prototype, ['audiostart', 'soundstart', 'speechstart', 'speechend', 'soundend', 'audioend', 'result', 'nomatch', 'error', 'start', 'end']);
  expose('SpeechRecognition', SpeechRecognition, { alias: ['webkitSpeechRecognition'] });
}

// ---- clipboard (https://w3c.github.io/clipboard-apis/) -------------------

{
  const KNOWN = ['text/plain', 'text/html', 'image/png', 'image/svg+xml'];
  const own = (t) => /^web [\w!#$&^.+-]+\/[\w!#$&^.+-]+$/.test(t);
  const items = new WeakMap(), item = (o) => { const i = items.get(o); if (!i) throw illegal(); return i; };
  class ClipboardItem {
    constructor(list, options = undefined) {
      if (!arguments.length) throw new TypeError("Failed to construct 'ClipboardItem': 1 argument required, but only 0 present.");
      if (list === null || typeof list !== 'object') throw new TypeError("Failed to construct 'ClipboardItem': The provided value is not of type 'object'.");
      const keys = Object.keys(list);
      for (const k of keys) if (!(k.startsWith('web ') ? own(k) : /^[\w!#$&^.+-]+\/[\w!#$&^.+-]+$/.test(k))) throw new TypeError(`Failed to construct 'ClipboardItem': '${k}' is not a valid type.`);
      if (!keys.length) throw new TypeError("Failed to construct 'ClipboardItem': Empty dictionary argument");
      const map = new Map();
      for (const k of keys) map.set(k, Promise.resolve(list[k]));
      for (const p of map.values()) p.catch(() => {});
      const { presentationStyle } = read(options, 'ClipboardItemOptions', [['presentationStyle', among(['unspecified', 'inline', 'attachment'], 'PresentationStyle'), 'unspecified']]);
      items.set(this, { map, types: frozen(keys), presentationStyle });
    }
    get types() { return item(this).types; }
    async getType(type) {
      const { map, get } = item(this);
      need(arguments, 1, 'getType', 'ClipboardItem');
      type = `${type}`;
      if (!map.has(type)) throw error('NotFoundError', "Failed to execute 'getType' on 'ClipboardItem': The type was not found");
      const v = await map.get(type);
      return v instanceof Blob ? v : new Blob([`${v}`], { type });
    }
    static supports(type) { need(arguments, 1, 'supports', 'ClipboardItem'); type = `${type}`; return KNOWN.includes(type) || own(type); }
  }
  Object.defineProperty(ClipboardItem, 'length', { value: 1, configurable: true });
  if (secure) expose('ClipboardItem', ClipboardItem);
  const ClipboardChangeEvent = event('ClipboardChangeEvent', [['changeId', (v) => BigInt.asUintN(128, BigInt(v)), BigInt(0)], ['types', (v) => frozen(sequence(v, 'types').map(str)), frozen([])]]);
  const may = async (method, kind) => {
    const no = (t) => error('NotAllowedError', `Failed to execute '${method}' on 'Clipboard': ${t}`);
    if (inactive()) throw no('Document is not focused.');
    if (!N.allows(kind)) throw no(`The Clipboard API has been blocked because of a permissions policy applied to the current document. See https://crbug.com/414348233 for more details.`);
    if (kind === 'clipboard-read' ? !await askFor([kind], 'wants to see what you have copied') : consent[kind] === 'denied') throw no(`${kind === 'clipboard-read' ? 'Read' : 'Write'} permission denied.`);
  };
  let changes = 0;
  const put = (list) => {
    if (!N.setClip(list)) throw error('NotAllowedError', "Failed to execute 'write' on 'Clipboard': The clipboard is in use.");
    fire(clipboard, new ClipboardChangeEvent('clipboardchange', { types: list.filter((_, i) => i % 2 === 0), changeId: BigInt(++changes) }));
  };
  const bytes = (s) => new TextEncoder().encode(s), { TextEncoder, TextDecoder } = global;
  /** HTML without what could do something. */
  const clean = (html) => {
    const d = new DOMParser().parseFromString(html, 'text/html');
    for (const e of [...d.querySelectorAll('script, noscript, meta, link, iframe, object, embed, base, template')]) e.remove();
    for (const e of [...d.querySelectorAll('*')]) for (const a of [...e.attributes]) if (/^on/i.test(a.name) || /^\s*javascript:/i.test(a.value)) e.removeAttribute(a.name);
    return d.documentElement.outerHTML;
  };
  const take = () => { const l = N.clip(), m = new Map(); for (let i = 0; i < l.length; i += 2) m.set(l[i], l[i + 1]); return m; };
  Object.assign(out, {
    async clipText() { await may('readText', 'clipboard-read'); const b = take().get('text/plain'); return b ? new TextDecoder().decode(b) : ''; },
    async clipWriteText(s) { await may('writeText', 'clipboard-write'); put(['text/plain', bytes(s.replace(/\r?\n/g, '\r\n'))]); },
    async clipRead(formats) {
      const { unsanitized } = read(formats, 'ClipboardUnsanitizedFormats', [['unsanitized', (v) => sequence(v, 'unsanitized').map(str), []]]);
      for (const f of unsanitized) if (f !== 'text/html') throw error('NotAllowedError', `Failed to execute 'read' on 'Clipboard': The unsanitized type ${f} is not supported.`);
      await may('read', 'clipboard-read');
      const o = {};
      for (const [type, b] of take()) o[type] = new Blob([type === 'text/html' && !unsanitized.length ? clean(new TextDecoder().decode(b)) : b], { type });
      return Object.keys(o).length ? [new ClipboardItem(o)] : [];
    },
    async clipWrite(data) {
      const l = sequence(data, 'data');
      for (const i of l) item(i);
      await may('write', 'clipboard-write');
      if (l.length > 1) throw error('NotAllowedError', "Failed to execute 'write' on 'Clipboard': Support for multiple ClipboardItems is not implemented.");
      if (!l.length) return;
      const { map } = item(l[0]), list = [];
      for (const type of map.keys()) if (!ClipboardItem.supports(type)) throw error('NotAllowedError', `Failed to execute 'write' on 'Clipboard': Type ${type} not supported on write.`);
      for (const [type, p] of map) {
        let v;
        try { v = await p; } catch (e) { throw error('NotAllowedError', "Failed to execute 'write' on 'Clipboard': A promise of the item was rejected."); }
        if (v instanceof Blob) {
          if (v.type && v.type.split(';')[0] !== type) throw error('NotAllowedError', `Failed to execute 'write' on 'Clipboard': Type ${v.type} does not match the blob's type ${type}`);
          v = await v.arrayBuffer();
        } else if (typeof v === 'object' && v !== null) throw new TypeError("Failed to execute 'write' on 'Clipboard': The value is not a string or Blob.");
        else v = bytes(`${v}`);
        if (type === 'image/png') { try { await global.createImageBitmap(new Blob([v], { type })); } catch (e) { throw error('DataError', "Failed to execute 'write' on 'Clipboard': Failed to read or decode Blob for clipboard item type image/png."); } }
        list.push(type, v instanceof Uint8Array ? v : new Uint8Array(v));
      }
      put(list);
    },
  });
}

// ---- touches -------------------------------------------------------------

{
  const kept = new WeakMap(), NUMBERS = ['clientX', 'clientY', 'force', 'pageX', 'pageY', 'radiusX', 'radiusY', 'rotationAngle', 'screenX', 'screenY'];
  class Touch {
    constructor(init) {
      if (!arguments.length) throw new TypeError("Failed to construct 'Touch': 1 argument required, but only 0 present.");
      const d = read(init, 'TouchInit', [...NUMBERS.map((k) => [k, /^(force|radius|rot)/.test(k) ? flt : dbl, 0]), ['identifier', int, REQUIRED], ['target', (v) => { if (!(v instanceof EventTarget)) throw new TypeError("Failed to read the 'target' property from 'TouchInit': Failed to convert value to 'EventTarget'."); return v; }, REQUIRED]]);
      kept.set(this, d);
    }
  }
  attributes(Touch, kept, ['identifier', 'target', 'screenX', 'screenY', 'clientX', 'clientY', 'pageX', 'pageY', 'radiusX', 'radiusY', 'rotationAngle', 'force']);
  expose('Touch', Touch);
  const lists = new WeakMap(), of = (o) => { const l = lists.get(o); if (!l) throw illegal(); return l; };
  class TouchList {
    constructor(key = 0, l) { secret(key); lists.set(this, l); l.forEach((t, i) => Object.defineProperty(this, i, { value: t, enumerable: true, configurable: true })); }
    get length() { return of(this).length; }
    item(index) { const l = of(this); need(arguments, 1, 'item', 'TouchList'); return l[index >>> 0] ?? null; }
  }
  Object.defineProperty(TouchList.prototype, Symbol.iterator, { value: Array.prototype[Symbol.iterator], writable: true, configurable: true });
  expose('TouchList', TouchList);
  const made = new WeakMap();
  /** The list for an array of touches that an event has. */
  out.touchList = (l) => {
    if (l instanceof TouchList) return l;
    let o = made.get(l);
    if (!o) { for (const t of l) if (!kept.has(t)) throw new TypeError("Failed to construct 'TouchEvent': Failed to convert value to 'Touch'."); made.set(l, o = new TouchList(SECRET, [...l])); }
    return o;
  };
}

// ---- motion, which there is no sensor for --------------------------------

{
  const XYZ = ['x', 'y', 'z'].map((k) => [k, orNull(dbl), null]), ABC = ['alpha', 'beta', 'gamma'].map((k) => [k, orNull(dbl), null]);
  const acceleration = plain('DeviceMotionEventAcceleration', ['x', 'y', 'z']), rotation = plain('DeviceMotionEventRotationRate', ['alpha', 'beta', 'gamma']);
  const part = (make, what, members) => orNull((v) => make.kept.has(v) ? v : make(read(v, what, members)));
  const Motion = event('DeviceMotionEvent', [['acceleration', part(acceleration, 'DeviceMotionEventAccelerationInit', XYZ), null], ['accelerationIncludingGravity', part(acceleration, 'DeviceMotionEventAccelerationInit', XYZ), null], ['interval', dbl, 0], ['rotationRate', part(rotation, 'DeviceMotionEventRotationRateInit', ABC), null]]);
  const Turn = event('DeviceOrientationEvent', [['absolute', flag, false], ...ABC]);
  const words = new WeakMap();
  class TextEvent extends global.UIEvent {
    constructor(key = 0) { secret(key); super(''); words.set(this, ''); }
    get data() { if (!words.has(this)) throw illegal(); return words.get(this); }
    initTextEvent(type, bubbles = false, cancelable = false, view = null, data = 'undefined') { if (!words.has(this)) throw illegal(); need(arguments, 1, 'initTextEvent', 'TextEvent'); this.initUIEvent(type, bubbles, cancelable, view, 0); words.set(this, `${data}`); }
  }
  Object.defineProperty(TextEvent.prototype.initTextEvent, 'length', { value: 1, configurable: true });
  expose('TextEvent', TextEvent);
  out.legacyEvent = (name) => name === 'textevent' ? new TextEvent(SECRET) : name === 'devicemotionevent' && secure ? new Motion('') : new Turn('');
  for (const C of [Motion, Turn]) extend(C, { async requestPermission() { return 'granted'; } });
}

// ---- keyboards (https://wicg.github.io/keyboard-map/) --------------------

if (secure) {
  const KEYS = { Backquote: 0x29, Digit1: 2, Digit2: 3, Digit3: 4, Digit4: 5, Digit5: 6, Digit6: 7, Digit7: 8, Digit8: 9, Digit9: 10, Digit0: 11, Minus: 12, Equal: 13, KeyQ: 16, KeyW: 17, KeyE: 18, KeyR: 19, KeyT: 20, KeyY: 21, KeyU: 22, KeyI: 23, KeyO: 24, KeyP: 25, BracketLeft: 26, BracketRight: 27, KeyA: 30, KeyS: 31, KeyD: 32, KeyF: 33, KeyG: 34, KeyH: 35, KeyJ: 36, KeyK: 37, KeyL: 38, Semicolon: 39, Quote: 40, Backslash: 43, KeyZ: 44, KeyX: 45, KeyC: 46, KeyV: 47, KeyB: 48, KeyN: 49, KeyM: 50, Comma: 51, Period: 52, Slash: 53, IntlBackslash: 86 };
  const maps = new WeakMap(), map = (o) => { const m = maps.get(o); if (!m) throw illegal(); return m; };
  class KeyboardLayoutMap {
    constructor(key = 0) { secret(key); const m = new Map(); for (const k in KEYS) { const c = N.keyAt(KEYS[k]); if (c) m.set(k, c); } maps.set(this, m); }
    get size() { return map(this).size; }
    get(key) { need(arguments, 1, 'get', 'KeyboardLayoutMap'); return map(this).get(`${key}`); }
    has(key) { need(arguments, 1, 'has', 'KeyboardLayoutMap'); return map(this).has(`${key}`); }
  }
  pairs(KeyboardLayoutMap, 'KeyboardLayoutMap', (o) => [...map(o)]);
  expose('KeyboardLayoutMap', KeyboardLayoutMap);
  let one, layout = null;
  class Keyboard {
    constructor(key = 0) { secret(key); }
    async lock(keyCodes = undefined) { if (this !== one) throw illegal(); if (keyCodes !== undefined) sequence(keyCodes, 'keyCodes').map(str); if (inactive()) throw error('InvalidStateError', 'Current document is detached.'); }
    unlock() { if (this !== one) throw illegal(); }
    async getLayoutMap() {
      if (this !== one) throw illegal();
      if (inactive()) throw error('InvalidStateError', 'Current document is detached.');
      if (!N.allows('keyboard-map')) throw error('SecurityError', 'getLayoutMap() must be called from a top-level browsing context or allowed by the permission policy.');
      return layout ??= new KeyboardLayoutMap(SECRET);
    }
  }
  Object.defineProperty(Keyboard.prototype.lock, 'length', { value: 0, configurable: true });
  expose('Keyboard', Keyboard);
  out.keyboard = one = new Keyboard(SECRET);

  let covers = false;
  class VirtualKeyboard extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    get boundingRect() { if (this !== board) throw illegal(); return rect ??= new global.DOMRect(); }
    get overlaysContent() { if (this !== board) throw illegal(); return covers; }
    set overlaysContent(v) { if (this !== board) throw illegal(); covers = !!v; }
    show() { if (this !== board) throw illegal(); } hide() { if (this !== board) throw illegal(); }
  }
  let board, rect;
  N.handlers(VirtualKeyboard.prototype, ['geometrychange']);
  expose('VirtualKeyboard', VirtualKeyboard);
  event('VirtualKeyboardGeometryChangeEvent', []);
  out.virtualKeyboard = board = new VirtualKeyboard(SECRET);
}

// ---- credentials (https://w3c.github.io/webappsec-credential-management/) -

if (secure) {
  const credential = new WeakMap(), of = (o) => { const d = credential.get(o); if (!d) throw illegal(); return d; };
  class Credential {
    constructor(key = 0, d) { secret(key); credential.set(this, d); }
    static async isConditionalMediationAvailable() { return false; }
  }
  attributes(Credential, credential, ['id', 'type']);
  expose('Credential', Credential);
  const filled = (v) => { v = usv(v); if (!v) throw new TypeError("'id' must not be empty."); return v; };
  const picture = (v) => { v = usv(v); if (!v) return v; const u = URL.parse(v, baseURL()); if (!u || u.protocol !== 'https:') throw error('SyntaxError', "'iconURL' should be a secure URL"); return u.href; };
  class PasswordCredential extends Credential {
    constructor(data) {
      if (!arguments.length) throw new TypeError("Failed to construct 'PasswordCredential': 1 argument required, but only 0 present.");
      let d = data;
      if (isElement(data, 'HTMLFormElement')) {
        const values = new global.FormData(data);
        d = {};
        for (const e of data.elements) {
          const name = e.name, v = values.get(name);
          if (!name || typeof v !== 'string') continue;
          for (const t of `${e.getAttribute('autocomplete') ?? ''}`.toLowerCase().split(/\s+/)) {
            if (t === 'new-password' || t === 'current-password') { if (t === 'new-password' || d.password === undefined) d.password = v; }
            else if (t === 'photo') d.iconURL = v; else if (t === 'name' || t === 'nickname') d.name = v; else if (t === 'username') d.id = v;
          }
        }
      }
      d = read(d, 'PasswordCredentialData', [['iconURL', picture, ''], ['id', filled, REQUIRED], ['name', usv, ''], ['password', filled, REQUIRED]]);
      super(SECRET, { ...d, type: 'password' });
    }
  }
  attributes(PasswordCredential, credential, ['password', 'name', 'iconURL']);
  expose('PasswordCredential', PasswordCredential);
  const secureURL = (v) => { const u = URL.parse(usv(v)); if (!u) throw error('SyntaxError', "'provider' is not a valid URL."); return u.origin; };
  class FederatedCredential extends Credential {
    constructor(data) {
      if (!arguments.length) throw new TypeError("Failed to construct 'FederatedCredential': 1 argument required, but only 0 present.");
      super(SECRET, { ...read(data, 'FederatedCredentialInit', [['iconURL', picture, ''], ['id', filled, REQUIRED], ['name', usv, ''], ['protocol', str, null], ['provider', secureURL, REQUIRED]]), type: 'federated' });
    }
  }
  attributes(FederatedCredential, credential, ['provider', 'protocol', 'name', 'iconURL']);
  expose('FederatedCredential', FederatedCredential);

  const encode = (b) => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  const decode = (s, what) => {
    s = `${s}`;
    if (!/^[\w-]*$/.test(s)) throw error('EncodingError', `'${what}' contains invalid base64url data`);
    try { return Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0)).buffer; } catch { throw error('EncodingError', `'${what}' contains invalid base64url data`); }
  };
  plain('AuthenticatorResponse', ['clientDataJSON']);
  const Response = global.AuthenticatorResponse;
  plain('AuthenticatorAttestationResponse', ['attestationObject'], { base: Response });
  extend(global.AuthenticatorAttestationResponse.prototype, { getTransports() { throw illegal(); }, getAuthenticatorData() { throw illegal(); }, getPublicKey() { throw illegal(); }, getPublicKeyAlgorithm() { throw illegal(); } });
  plain('AuthenticatorAssertionResponse', ['authenticatorData', 'signature', 'userHandle'], { base: Response });
  const listed = (v, what) => sequence(v, what).map((c) => { const { id, ...more } = read(c, 'PublicKeyCredentialDescriptorJSON', [['id', (v) => decode(v, `${what}.id`), REQUIRED], ['transports', (v) => sequence(v, 'transports').map(str)], ['type', str, REQUIRED]]); return { ...more, id }; });
  const extensions = (v) => {
    const o = { ...dictionary(v, 'AuthenticationExtensionsClientInputsJSON') };
    if (o.prf) { const pair = (p) => { const r = { first: decode(p.first, 'extensions.prf.eval.first') }; if (p.second !== undefined) r.second = decode(p.second, 'extensions.prf.eval.second'); return r; }; const p = o.prf; o.prf = {}; if (p.eval) o.prf.eval = pair(p.eval); if (p.evalByCredential) { o.prf.evalByCredential = {}; for (const k of Object.keys(p.evalByCredential)) o.prf.evalByCredential[k] = pair(p.evalByCredential[k]); } }
    if (o.largeBlob?.write !== undefined) o.largeBlob = { ...o.largeBlob, write: decode(o.largeBlob.write, 'extensions.largeBlob.write') };
    return o;
  };
  class PublicKeyCredential extends Credential {
    constructor(key = 0) { secret(key); super(SECRET, {}); }
    get rawId() { return of(this).rawId; } get response() { return of(this).response; } get authenticatorAttachment() { return of(this).authenticatorAttachment; }
    getClientExtensionResults() { return of(this).extensions; }
    toJSON() { const d = of(this); return { id: d.id, rawId: encode(d.rawId), type: d.type }; }
    static async isConditionalMediationAvailable() { return false; }
    static async isUserVerifyingPlatformAuthenticatorAvailable() { return false; }
    static async getClientCapabilities() { return { conditionalCreate: false, conditionalGet: false, hybridTransport: false, passkeyPlatformAuthenticator: false, relatedOrigins: false, signalAllAcceptedCredentials: false, signalCurrentUserDetails: false, signalUnknownCredential: false, userVerifyingPlatformAuthenticator: false }; }
    static parseCreationOptionsFromJSON(options) {
      need(arguments, 1, 'parseCreationOptionsFromJSON', 'PublicKeyCredential');
      return read(options, 'PublicKeyCredentialCreationOptionsJSON', [['attestation', str, 'none'], ['attestationFormats', (v) => sequence(v, 'attestationFormats').map(str)], ['authenticatorSelection', (v) => ({ ...dictionary(v, 'AuthenticatorSelectionCriteria') })], ['challenge', (v) => decode(v, 'challenge'), REQUIRED], ['excludeCredentials', (v) => listed(v, 'excludeCredentials'), []], ['extensions', extensions], ['hints', (v) => sequence(v, 'hints').map(str), []],
        ['pubKeyCredParams', (v) => sequence(v, 'pubKeyCredParams').map((p) => read(p, 'PublicKeyCredentialParameters', [['alg', int, REQUIRED], ['type', str, REQUIRED]])), REQUIRED], ['rp', (v) => read(v, 'PublicKeyCredentialRpEntity', [['id', str], ['name', str, REQUIRED]]), REQUIRED], ['timeout', uint], ['user', (v) => read(v, 'PublicKeyCredentialUserEntityJSON', [['displayName', str, REQUIRED], ['id', (v) => decode(v, 'user.id'), REQUIRED], ['name', str, REQUIRED]]), REQUIRED]]);
    }
    static parseRequestOptionsFromJSON(options) {
      need(arguments, 1, 'parseRequestOptionsFromJSON', 'PublicKeyCredential');
      return read(options, 'PublicKeyCredentialRequestOptionsJSON', [['allowCredentials', (v) => listed(v, 'allowCredentials'), []], ['challenge', (v) => decode(v, 'challenge'), REQUIRED], ['extensions', extensions], ['hints', (v) => sequence(v, 'hints').map(str), []], ['rpId', str], ['timeout', uint], ['userVerification', str, 'preferred']]);
    }
    static async signalUnknownCredential(options) { read(options, 'UnknownCredentialOptions', [['credentialId', (v) => decode64(v), REQUIRED], ['rpId', str, REQUIRED]]); }
    static async signalAllAcceptedCredentials(options) { read(options, 'AllAcceptedCredentialsOptions', [['allAcceptedCredentialIds', (v) => sequence(v, 'allAcceptedCredentialIds').map(decode64), REQUIRED], ['rpId', str, REQUIRED], ['userId', (v) => decode64(v), REQUIRED]]); }
    static async signalCurrentUserDetails(options) { read(options, 'CurrentUserDetailsOptions', [['displayName', str, REQUIRED], ['name', str, REQUIRED], ['rpId', str, REQUIRED], ['userId', (v) => decode64(v), REQUIRED]]); }
  }
  const decode64 = (v) => { try { return decode(v, 'id'); } catch { throw new TypeError('Invalid base64url string.'); } };
  expose('PublicKeyCredential', PublicKeyCredential);

  let one;
  const start = (o, args, method) => {
    if (o !== one) throw illegal();
    if (inactive()) throw error('InvalidStateError', 'The document is not active.');
  };
  const listening = (o) => { const s = o.signal; if (s === undefined) return; if (!(s instanceof AbortSignal)) throw new TypeError("Failed to read the 'signal' property: Failed to convert value to 'AbortSignal'."); if (s.aborted) throw s.reason; };
  const passkey = (o, kind) => {
    const { publicKey } = o;
    if (origin() === 'null') throw error('NotAllowedError', 'The origin of the document is opaque.');
    if (!N.allows(`publickey-credentials-${kind}`)) throw error('NotAllowedError', `The 'publickey-credentials-${kind}' feature is not enabled in this document. Permissions Policy may be used to delegate Web Authentication capabilities to cross-origin child frames.`);
    if (publicKey === null || typeof publicKey !== 'object') throw new TypeError("The provided value is not of type 'object'.");
    if (publicKey.challenge === undefined) throw new TypeError("Failed to read the 'challenge' property: Required member is undefined.");
    const domain = kind === 'create' ? publicKey.rp?.id : publicKey.rpId, host = global.location.hostname;
    if (domain !== undefined && domain !== host && !host.endsWith(`.${domain}`)) throw error('SecurityError', 'The relying party ID is not a registrable domain suffix of, nor equal to the current domain.');
    // No authenticator can be asked yet.
    throw error('NotAllowedError', 'The operation either timed out or was not allowed. See: https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.');
  };
  class CredentialsContainer {
    constructor(key = 0) { secret(key); }
    async get(options = undefined) {
      start(this, arguments, 'get');
      const o = dictionary(options, 'CredentialRequestOptions');
      if (o.mediation !== undefined) among(['silent', 'optional', 'conditional', 'required'], 'CredentialMediationRequirement')(o.mediation);
      listening(o);
      if ((o.password || o.federated) && origin() === 'null') throw error('NotAllowedError', 'The origin of the document is opaque.');
      if (o.password !== undefined && global.parent !== global) throw error('NotAllowedError', "The following credential operations can only occur in a document which is same-origin with all of its ancestors: storage/retrieval of 'PasswordCredential' and 'FederatedCredential', storage of 'PublicKeyCredential'.");
      if (o.publicKey !== undefined) passkey(o, 'get');
      return null;
    }
    async store(cred) {
      start(this, arguments, 'store'); need(arguments, 1, 'store', 'CredentialsContainer');
      if (origin() === 'null') throw error('SecurityError', 'The origin of the document is opaque.');
      const d = credential.get(cred);
      if (!d) throw new TypeError("Failed to execute 'store' on 'CredentialsContainer': parameter 1 is not of type 'Credential'.");
      if (d.type !== 'password' && d.type !== 'federated') throw error('NotSupportedError', 'Store operation not permitted for this credential type.');
    }
    async create(options = undefined) {
      start(this, arguments, 'create');
      const o = dictionary(options, 'CredentialCreationOptions');
      listening(o);
      const kinds = ['password', 'federated', 'publicKey'].filter((k) => o[k] !== undefined && o[k] !== null);
      if (kinds.length !== 1) throw error('NotSupportedError', "Only exactly one of 'password', 'federated', and 'publicKey' credential types are currently supported.");
      if (kinds[0] === 'publicKey') passkey(o, 'create');
      return kinds[0] === 'password' ? new PasswordCredential(o.password) : new FederatedCredential(o.federated);
    }
    async preventSilentAccess() { start(this, arguments, 'preventSilentAccess'); }
  }
  for (const k of ['get', 'create']) Object.defineProperty(CredentialsContainer.prototype[k], 'length', { value: 0, configurable: true });
  expose('CredentialsContainer', CredentialsContainer);
  out.credentials = one = new CredentialsContainer(SECRET);
}

// ---- small things --------------------------------------------------------

{
  const none = () => error('NotFoundError', 'No remote playback devices found.');
  const media = new WeakMap(), of = (o) => { const m = media.get(o); if (!m) throw illegal(); return m; };
  let watches = 0;
  class RemotePlayback extends EventTarget {
    constructor(key = 0, e) { secret(key); super(); media.set(this, { e, ids: new Set() }); }
    get state() { of(this); return 'disconnected'; }
    async watchAvailability(callback) {
      const m = of(this);
      need(arguments, 1, 'watchAvailability', 'RemotePlayback');
      if (!callable(callback)) throw new TypeError("Failed to execute 'watchAvailability' on 'RemotePlayback': parameter 1 is not of type 'Function'.");
      if (m.e.disableRemotePlayback) throw error('InvalidStateError', 'disableRemotePlayback attribute is present.');
      const id = ++watches;
      m.ids.add(id);
      setTimeout(() => { if (m.ids.has(id)) call(callback, undefined, false); });
      return id;
    }
    async cancelWatchAvailability(id = undefined) {
      const m = of(this);
      if (m.e.disableRemotePlayback) throw error('InvalidStateError', 'disableRemotePlayback attribute is present.');
      if (id === undefined) m.ids.clear(); else if (!m.ids.delete(id | 0)) throw error('NotFoundError', 'A callback with the given id is not found.');
    }
    async prompt() {
      const m = of(this);
      if (m.e.disableRemotePlayback) throw error('InvalidStateError', 'disableRemotePlayback attribute is present.');
      if (inactive() || N.activation() < 2) throw error('InvalidAccessError', 'RemotePlayback::prompt() requires user gesture.');
      throw none();
    }
  }
  Object.defineProperty(RemotePlayback.prototype.cancelWatchAvailability, 'length', { value: 0, configurable: true });
  N.handlers(RemotePlayback.prototype, ['connecting', 'connect', 'disconnect']);
  expose('RemotePlayback', RemotePlayback);
  const remotes = new WeakMap();
  out.remote = (e) => { let r = remotes.get(e); if (!r) remotes.set(e, r = new RemotePlayback(SECRET, e)); return r; };

  const inputs = new WeakMap();
  class InputDeviceCapabilities { constructor(init = undefined) { inputs.set(this, read(init, 'InputDeviceCapabilitiesInit', [['firesTouchEvents', flag, false]])); } }
  Object.defineProperty(InputDeviceCapabilities, 'length', { value: 0, configurable: true });
  attributes(InputDeviceCapabilities, inputs, ['firesTouchEvents']);
  expose('InputDeviceCapabilities', InputDeviceCapabilities);

  class Scheduling { constructor(key = 0) { secret(key); } isInputPending(options = undefined) { if (this !== out.scheduling) throw illegal(); dictionary(options, 'IsInputPendingOptions'); return false; } }
  Object.defineProperty(Scheduling.prototype.isInputPending, 'length', { value: 0, configurable: true });
  expose('Scheduling', Scheduling);
  out.scheduling = new Scheduling(SECRET);

  const trail = plain('DelegatedInkTrailPresenter', ['presentationArea']);
  extend(trail.cls.prototype, { updateInkTrailStartPoint(event, style) {
    if (!trail.kept.has(this)) throw illegal();
    need(arguments, 2, 'updateInkTrailStartPoint', 'DelegatedInkTrailPresenter');
    if (!(event instanceof global.PointerEvent)) throw new TypeError("Failed to execute 'updateInkTrailStartPoint' on 'DelegatedInkTrailPresenter': parameter 1 is not of type 'PointerEvent'.");
    const s = read(style, 'InkTrailStyle', [['color', str, REQUIRED], ['diameter', dbl, REQUIRED]]);
    if (!event.isTrusted) throw error('NotAllowedError', 'Only trusted pointerevents are accepted.');
    if (!(s.diameter > 0)) throw error('NotSupportedError', 'Delegated ink trail diameter must be greater than 0.');
    if (!global.CSS.supports('color', s.color)) throw new TypeError('Unknown color.');
  } });
  class Ink {
    constructor(key = 0) { secret(key); }
    async requestPresenter(param = undefined) {
      if (this !== out.ink) throw illegal();
      const { presentationArea } = read(param, 'InkPresenterParam', [['presentationArea', orNull((v) => { if (!(v instanceof global.Element)) throw new TypeError("Failed to read the 'presentationArea' property from 'InkPresenterParam': Failed to convert value to 'Element'."); return v; }), null]]);
      if (presentationArea && presentationArea.ownerDocument !== global.document) throw error('NotAllowedError', 'Presentation area element does not belong to the document.');
      return trail({ presentationArea });
    }
  }
  Object.defineProperty(Ink.prototype.requestPresenter, 'length', { value: 0, configurable: true });
  expose('Ink', Ink);
  out.ink = new Ink(SECRET);

  class External { constructor(key = 0) { secret(key); } AddSearchProvider() {} IsSearchProviderInstalled() {} }
  expose('External', External);
  out.external = new External(SECRET);

  // Documents and frames have the same class, which has had two names.
  const policies = new WeakMap(), frame = (o) => { if (!policies.has(o)) throw illegal(); return policies.get(o); };
  class PermissionsPolicy {
    constructor(key = 0, e) { secret(key); policies.set(this, e); }
    allowsFeature(feature, origin = undefined) {
      const e = frame(this);
      need(arguments, 1, 'allowsFeature', 'FeaturePolicy');
      let o = '';
      if (origin !== undefined) { o = URL.parse(`${origin}`)?.origin; if (!o || o === 'null') return false; }
      return N.featureOrigins(`${feature}`, e, o);
    }
    features() { return N.features(false, frame(this)); }
    allowedFeatures() { return N.features(true, frame(this)); }
    getAllowlistForFeature(feature) { const e = frame(this); need(arguments, 1, 'getAllowlistForFeature', 'FeaturePolicy'); return N.featureOrigins(`${feature}`, e, undefined); }
  }
  Object.defineProperty(PermissionsPolicy.prototype.allowsFeature, 'length', { value: 1, configurable: true });
  expose('PermissionsPolicy', PermissionsPolicy, { alias: ['FeaturePolicy'] });
  const made = new WeakMap();
  out.policy = (e) => { let p = made.get(e); if (!p) made.set(e, p = new PermissionsPolicy(SECRET, e.nodeType === 9 ? null : e)); return p; };

  out.quality = plain('VideoPlaybackQuality', ['creationTime', 'totalVideoFrames', 'droppedVideoFrames', 'corruptedVideoFrames']);
}
return out;
})
