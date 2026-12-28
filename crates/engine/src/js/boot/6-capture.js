// ---- media capture -------------------------------------------------------

// Tracks, streams and devices: https://w3c.github.io/mediacapture-main/. What
// tracks of the same origin share is a source: `feed` is the number of its
// pictures and `tap` that of its sound (see `capture.rs`).
const streamTracks = new WeakMap();
const trackOf = (t) => { const s = streamTracks.get(t); if (!s) throw new TypeError('Illegal invocation'); return s; };
/** A new track of a source. */
const makeTrack = (source, more = {}, Class = MediaStreamTrack) => {
  const t = new Class(SECRET);
  source.tracks ??= new Set();
  source.tracks.add(t);
  streamTracks.set(t, { id: uuid(), seen: source.device ? givenBy(source) : null, source, enabled: true, muted: !!source.muted, state: 'live', hint: '', constraints: {}, watchers: new Set(), streams: new Set(), ...more });
  return t;
};
const tellTrack = (t, what) => { for (const f of [...trackOf(t).watchers]) f(what, t); };
/** Has a function told about a track: `frame`, `ended`, `enabled` or `muted`. */
function watchTrack(t, f) {
  const s = trackOf(t);
  s.watchers.add(f);
  if (s.state === 'live') s.source.begin?.();
  return () => { s.watchers.delete(f); if (![...s.source.tracks].some((t) => trackOf(t).watchers.size)) s.source.rest?.(); };
}
/** A track is over, by itself if it says so. */
function endTrack(t, says) {
  const s = trackOf(t);
  if (s.state === 'ended') return;
  if (s.stats) tally(s);
  const { deviceId, facingMode, groupId } = settingsOf(t);
  s.last = { ...(deviceId === undefined ? {} : { deviceId }), ...(facingMode === undefined ? {} : { facingMode }), ...(groupId === undefined ? {} : { groupId }) };
  s.state = 'ended';
  s.source.tracks.delete(t);
  if (!s.source.tracks.size) s.source.stop?.();
  if (says) N.fire(t, 'ended');
  tellTrack(t, 'ended');
  for (const m of [...s.streams]) if (!m.active) setTimeout(() => { if (!m.active) N.fire(m, 'inactive'); });
}
function muteTrack(t, on) {
  const s = trackOf(t);
  if (s.muted === on || s.state === 'ended') return;
  s.muted = on;
  N.fire(t, on ? 'mute' : 'unmute');
  tellTrack(t, 'muted');
}
/** A source has a new picture. */
function newFrame(source, size) {
  [source.width, source.height] = size;
  source.frames = (source.frames ?? 0) + 1;
  for (const t of [...source.tracks]) { if (trackOf(t).muted) muteTrack(t, false); tellTrack(t, 'frame'); }
}
const settingsOf = (t) => {
  const { source: s, id, last, chosen } = trackOf(t);
  if (last) return last;
  if (s.kind === 'audio') return { autoGainControl: false, channelCount: 2, deviceId: s.deviceId ?? id, echoCancellation: false, ...(s.groupId ? { groupId: s.groupId } : {}), latency: 0.01, noiseSuppression: false, sampleRate: s.rate ?? 48000, sampleSize: 16, voiceIsolation: false, ...chosen };
  const [width, height] = s.size?.() ?? [s.width ?? 0, s.height ?? 0];
  return { ...(width && height ? { aspectRatio: width / height } : {}), deviceId: s.deviceId ?? id, ...(s.groupId ? { facingMode: 'user', groupId: s.groupId } : {}), frameRate: s.rate ?? 60, height, resizeMode: 'none', width, ...s.shares, ...chosen };
};
const capabilitiesOf = (s, id) => {
  if (s.kind === 'audio') {
    const either = s.device ? [true, false] : [false], echo = s.device ? [true, false, 'all', 'remote-only'] : [false];
    return { autoGainControl: either, ...(s.device ? { channelCount: { max: 2, min: 1 } } : {}), deviceId: s.deviceId ?? id, echoCancellation: echo, ...(s.groupId ? { groupId: s.groupId } : {}),
      ...(s.device ? { latency: { max: 0.02, min: 0.005 } } : {}), noiseSuppression: either, ...(s.device ? { sampleRate: { max: 48000, min: 48000 } } : {}), sampleSize: { max: 16, min: 16 }, voiceIsolation: [false] };
  }
  const [width, height] = s.most ?? s.size?.() ?? [s.width ?? 0, s.height ?? 0];
  return { aspectRatio: { max: width, min: height ? 1 / height : 0 }, deviceId: s.deviceId ?? id, facingMode: s.groupId ? ['user'] : [], frameRate: { max: s.device ? 60 : s.rate ?? 60, min: s.device ? 1 : 0 }, ...(s.groupId ? { groupId: s.groupId } : {}),
    height: { max: height, min: 1 }, resizeMode: ['none', 'crop-and-scale'], width: { max: width, min: 1 } };
};
/** What the device of a source has given so far, and how much of it was left out. */
const givenBy = (source) => { const [all, skipped] = N.feedCounts(source.feed ?? 0), [a, b] = source.before ?? [0, 0]; return [all + a, skipped + b]; };
/** Brings the counters of a track up to date; those of tracks that are off stand still. */
function tally(s) {
  const now = givenBy(s.source), old = s.seen ?? now;
  s.seen = now;
  s.counts ??= [0, 0];
  if (s.enabled && s.state === 'live') s.counts = s.counts.map((c, i) => c + now[i] - old[i]);
  return s.counts;
}
/** The counters stay the same until the script lets go. */
const steady = (s) => {
  if (!s.steady) { s.steady = tally(s); queueMicrotask(() => { s.steady = null; }); }
  return s.steady;
};
class MediaStreamTrackAudioStats {
  #s;
  constructor(key = 0, s = null) { secret(key); this.#s = s; }
  get deliveredFrames() { return steady(this.#s)[0]; } get deliveredFramesDuration() { return steady(this.#s)[0] / 48; }
  get totalFrames() { return steady(this.#s)[0]; } get totalFramesDuration() { return steady(this.#s)[0] / 48; }
  // The microphone hands its sound over in parts this long.
  get latency() { return steady(this.#s)[0] ? 10 : 0; } get averageLatency() { return this.latency; }
  get minimumLatency() { return this.latency; } get maximumLatency() { return this.latency; }
  resetLatency() { this.#s; }
  toJSON() {
    const { deliveredFrames, deliveredFramesDuration, totalFrames, totalFramesDuration, latency, averageLatency, minimumLatency, maximumLatency } = this;
    return { deliveredFrames, deliveredFramesDuration, totalFrames, totalFramesDuration, latency, averageLatency, minimumLatency, maximumLatency };
  }
}
class MediaStreamTrackVideoStats {
  #s;
  constructor(key = 0, s = null) { secret(key); this.#s = s; }
  get deliveredFrames() { const [all, skipped] = steady(this.#s); return all - skipped; }
  get discardedFrames() { return steady(this.#s)[1]; } get totalFrames() { return steady(this.#s)[0]; }
  toJSON() { const { deliveredFrames, discardedFrames, totalFrames } = this; return { deliveredFrames, discardedFrames, totalFrames }; }
}
if (N.isPage()) { expose('MediaStreamTrackAudioStats', MediaStreamTrackAudioStats); expose('MediaStreamTrackVideoStats', MediaStreamTrackVideoStats); }
class MediaStreamTrack extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  get kind() { return trackOf(this).source.kind; } get id() { return trackOf(this).id; } get label() { return trackOf(this).source.label ?? ''; }
  get enabled() { return trackOf(this).enabled; }
  set enabled(v) { const s = trackOf(this); if (s.enabled === !!v) return; tally(s); s.enabled = !!v; tellTrack(this, 'enabled'); }
  get muted() { return trackOf(this).muted; } get readyState() { return trackOf(this).state; }
  get stats() { const s = trackOf(this); return s.source.kind === 'audio' ? s.stats ??= new MediaStreamTrackAudioStats(SECRET, s) : s.source.device ? s.stats ??= new MediaStreamTrackVideoStats(SECRET, s) : null; }
  get contentHint() { return trackOf(this).hint; }
  set contentHint(v) { const s = trackOf(this); v = `${v}`; if ((s.source.kind === 'audio' ? ['', 'speech', 'speech-recognition', 'music'] : ['', 'motion', 'detail', 'text']).includes(v)) s.hint = v; }
  clone() {
    const { source, enabled, muted, state, hint, constraints, last, chosen } = trackOf(this);
    const t = makeTrack(source, { enabled, muted, state, hint, constraints, last, chosen }, this.constructor);
    if (state === 'ended') source.tracks.delete(t);
    return t;
  }
  stop() { endTrack(this, false); }
  getCaptureHandle() { trackOf(this); return null; }
  getCapabilities() { const s = trackOf(this); return capabilitiesOf(s.source, s.id); }
  getConstraints() { return structuredClone(trackOf(this).constraints); }
  getSettings() { return { ...settingsOf(this) }; }
  async applyConstraints(constraints = undefined) {
    const how = "Failed to execute 'applyConstraints' on 'MediaStreamTrack'";
    const s = trackOf(this), c = readConstraints(dictionary(constraints, 'MediaTrackConstraints'), how);
    if (s.state === 'ended') return;
    const chosen = choose(s.source.kind, c, capabilitiesOf(s.source, s.id), s.source);
    s.constraints = c.given;
    if (!s.source.device) return;
    await Promise.resolve();
    s.chosen = s.source.kind === 'audio' ? chosen : { resizeMode: chosen.resizeMode };
    if (s.source.kind === 'video') await s.source.change(chosen);
  }
}
N.handlers(MediaStreamTrack.prototype, ['mute', 'unmute', 'ended', 'capturehandlechange']);
if (N.isPage()) expose('MediaStreamTrack', MediaStreamTrack);
class CanvasCaptureMediaStreamTrack extends MediaStreamTrack {
  get canvas() { return trackOf(this).source.canvas; }
  requestFrame() { trackOf(this).source.grab(true); }
}
if (N.isPage()) expose('CanvasCaptureMediaStreamTrack', CanvasCaptureMediaStreamTrack);

class OverconstrainedError extends DOMException {
  #c;
  constructor(constraint, message = '') { if (!arguments.length) throw new TypeError("Failed to construct 'OverconstrainedError': 1 argument required, but only 0 present."); super(message, 'OverconstrainedError'); this.#c = `${constraint}`; }
  get constraint() { return this.#c; }
}
if (N.isPage()) expose('OverconstrainedError', OverconstrainedError);

// -- constraints --
const NUMBERS = ['width', 'height', 'aspectRatio', 'frameRate', 'sampleRate', 'sampleSize', 'latency', 'channelCount', 'exposureCompensation', 'exposureTime', 'colorTemperature', 'iso', 'brightness', 'contrast', 'pan', 'saturation', 'sharpness', 'focusDistance', 'tilt', 'zoom'];
const WORDS = ['facingMode', 'resizeMode', 'deviceId', 'groupId', 'displaySurface', 'whiteBalanceMode', 'exposureMode', 'focusMode'], FLAGS = ['echoCancellation', 'autoGainControl', 'noiseSuppression', 'voiceIsolation', 'torch', 'suppressLocalAudioPlayback'];
const OF_SOUND = ['sampleRate', 'sampleSize', 'latency', 'channelCount', 'echoCancellation', 'autoGainControl', 'noiseSuppression', 'voiceIsolation', 'suppressLocalAudioPlayback'], OF_BOTH = ['deviceId', 'groupId'];
/** Reads constraints: what was given, and sets of names with what is wanted. */
function readConstraints(o, how) {
  const kinds = [
    [NUMBERS, (v) => { v = +v; if (!isFinite(v)) throw new TypeError(`${how}: The provided double value is non-finite.`); return v; }],
    [WORDS, (v) => typeof v === 'object' && v ? sequence(v, 'value').map((x) => `${x}`) : `${v}`],
    [FLAGS, (v) => typeof v === 'string' ? v : !!v],
  ];
  const one = (o, given) => {
    const set = [];
    for (const [names, convert] of kinds) for (const n of names) {
      const v = o[n];
      if (v === undefined) continue;
      if (typeof v === 'object' && v !== null && !v[Symbol.iterator]) {
        const w = {};
        for (const k of ['exact', 'ideal', 'max', 'min']) if ((names === NUMBERS || k === 'exact' || k === 'ideal') && v[k] !== undefined) w[k] = convert(v[k]);
        given[n] = { ...w }; set.push([n, w, names]);
      } else { given[n] = convert(v); set.push([n, { ideal: given[n] }, names]); }
    }
    return set;
  };
  const given = {}, sets = [one(o, given)];
  if (o.advanced !== undefined) given.advanced = sequence(o.advanced, 'advanced').map((a) => {
    const g = {};
    // What is ideal elsewhere is demanded here.
    sets.push(one(dictionary(a, 'MediaTrackConstraintSet'), g).map(([n, w, k]) => [n, w.ideal !== undefined ? { ...w, exact: w.ideal } : w, k]));
    return g;
  });
  return { given, sets };
}
const manyOf = (v) => Array.isArray(v) ? v : [v];
/** Whether something is able to do what is demanded of it. */
function meets(able, w, names) {
  if (names === NUMBERS) return typeof able === 'object' && (w.exact ?? able.min) >= able.min && (w.exact ?? able.max) <= able.max && (w.min ?? able.min) <= able.max && (w.max ?? able.max) >= able.min && (w.min ?? -Infinity) <= (w.max ?? Infinity);
  return w.exact === undefined || manyOf(w.exact).some((x) => manyOf(able).includes(x));
}
/** Finds settings for constraints ("SelectSettings"), or throws. */
function choose(kind, c, able, source = {}) {
  let out = {};
  if (kind === 'video') out = { width: source.most ? 640 : able.width.max, height: source.most ? 480 : able.height.max, frameRate: Math.min(30, able.frameRate.max), resizeMode: 'none' };
  else if (source.device) out = { autoGainControl: true, channelCount: 1, echoCancellation: true, noiseSuppression: true };
  // Those that do not fit this kind of track do not matter.
  const known = (n) => OF_BOTH.includes(n) || OF_SOUND.includes(n) === (kind === 'audio');
  const wants = new Map();
  for (const [n, w] of c.sets[0]) if (OF_BOTH.includes(n) && manyOf(w.ideal ?? '').some((x) => x.length > 500)) throw new OverconstrainedError(n);
  // Pictures that are not to be cut have the size that the camera gives.
  const plain = kind === 'video' && source.device && c.sets[0].find(([n, w]) => n === 'width' && w.exact !== undefined);
  if (plain && plain[1].exact % 16 && c.sets[0].some(([n, w]) => n === 'resizeMode' && `${w.exact}` === 'none')) throw new OverconstrainedError('width');
  c.sets.forEach((set, i) => {
    const mine = set.filter(([n]) => known(n));
    const bad = mine.find(([n, w, k]) => (w.exact ?? w.min ?? w.max) !== undefined && !(n in able && meets(able[n], w, k)));
    if (bad) { if (i === 0) throw new OverconstrainedError(bad[0]); return; }
    for (const [n, w] of mine) wants.set(n, { ...wants.get(n), ...w });
  });
  const clamp = (x, w, a) => Math.min(Math.max(x, w.min ?? a.min, a.min), w.max ?? a.max, a.max);
  for (const [n, w] of wants) {
    const v = w.exact ?? w.ideal, a = able[n];
    if (a && typeof a === 'object' && !Array.isArray(a)) out[n] = clamp(v ?? out[n] ?? a.max, w, a);
    else if (Array.isArray(a) && v !== undefined) { const f = manyOf(v).find((x) => a.includes(x)); if (f !== undefined) out[n] = f; }
  }
  if (kind === 'video') {
    const w = wants.get('width'), h = wants.get('height'), r = wants.get('aspectRatio'), ratio = r ? out.aspectRatio : 4 / 3;
    if (w && (!h || r)) out.height = clamp(Math.round(out.width / ratio), h ?? {}, able.height); else if (h || r) out.width = clamp(Math.round(out.height * ratio), w ?? {}, able.width);
    out.width = Math.max(1, Math.round(out.width)); out.height = Math.max(1, Math.round(out.height));
  }
  return out;
}

// -- streams --
const streamLists = new WeakMap(), streamList = (s) => { const l = streamLists.get(s); if (!l) throw new TypeError('Illegal invocation'); return l; };
/** Who wants to know when the tracks of a stream change. */
const streamWatchers = new WeakMap();
const watchStream = (m, f) => { let l = streamWatchers.get(m); if (!l) streamWatchers.set(m, l = new Set()); l.add(f); return () => l.delete(f); };
const tellStream = (m) => { for (const f of [...streamWatchers.get(m) ?? []]) f(); };
/** An empty stream with the name that another page gave it. */
let nameStream;
class MediaStream extends EventTarget {
  #id = uuid();
  constructor(from = undefined) {
    super();
    const l = [];
    streamLists.set(this, l);
    if (from !== undefined) for (const t of streamLists.get(from)?.values() ?? sequence(from, 'value')) {
      if (!streamTracks.has(t)) throw new TypeError("Failed to construct 'MediaStream': Failed to convert value to 'MediaStreamTrack'.");
      if (!l.includes(t)) { l.push(t); trackOf(t).streams.add(this); }
    }
  }
  get id() { return this.#id; }
  get active() { return streamList(this).some((t) => t.readyState === 'live'); }
  getTracks() { return [...streamList(this)]; }
  getAudioTracks() { return streamList(this).filter((t) => t.kind === 'audio'); }
  getVideoTracks() { return streamList(this).filter((t) => t.kind === 'video'); }
  getTrackById(id) { need(arguments, 1, 'getTrackById', 'MediaStream'); return streamList(this).find((t) => t.id === `${id}`) ?? null; }
  addTrack(track) { MediaStream.#track(track, 'addTrack'); addTo(this, track); }
  removeTrack(track) { MediaStream.#track(track, 'removeTrack'); takeFrom(this, track); }
  clone() { return new MediaStream(streamList(this).map((t) => t.clone())); }
  static { nameStream = (id) => { const m = new MediaStream(); m.#id = id; return m; }; }
  static #track(t, how) { if (!streamTracks.has(t)) throw new TypeError(`Failed to execute '${how}' on 'MediaStream': parameter 1 is not of type 'MediaStreamTrack'.`); }
}
function addTo(m, t) {
  const l = streamList(m);
  if (l.includes(t)) return false;
  const was = m.active;
  l.push(t); trackOf(t).streams.add(m);
  if (!was && m.active) setTimeout(() => { if (m.active) N.fire(m, 'active'); });
  tellStream(m);
  return true;
}
function takeFrom(m, t) {
  const l = streamList(m), i = l.indexOf(t), was = m.active;
  if (i < 0) return false;
  l.splice(i, 1); trackOf(t).streams.delete(m);
  if (was && !m.active) setTimeout(() => { if (!m.active) N.fire(m, 'inactive'); });
  tellStream(m);
  return true;
}
N.handlers(MediaStream.prototype, ['addtrack', 'removetrack', 'active', 'inactive']);
if (N.isPage()) expose('MediaStream', MediaStream, { alias: ['webkitMediaStream'] });
class MediaStreamTrackEvent extends Event {
  #t;
  constructor(type, init) {
    const how = "Failed to construct 'MediaStreamTrackEvent'";
    if (arguments.length < 2) throw new TypeError(`${how}: 2 arguments required, but only ${arguments.length} present.`);
    super(type, init);
    const t = dictionary(init, 'MediaStreamTrackEventInit').track;
    if (!streamTracks.has(t)) throw new TypeError(`${how}: Failed to read the 'track' property from 'MediaStreamTrackEventInit': ${t === undefined ? 'Required member is undefined.' : "Failed to convert value to 'MediaStreamTrack'."}`);
    this.#t = t;
  }
  get track() { return this.#t; }
}
if (N.isPage()) expose('MediaStreamTrackEvent', MediaStreamTrackEvent);

// -- streams from canvases --
function captureCanvas(canvas, rate) {
  const how = "Failed to execute 'captureStream' on 'HTMLCanvasElement'", sent = rate !== undefined;
  if (sent) { rate = +rate; if (!isFinite(rate)) throw new TypeError(`${how}: The provided double value is non-finite.`); if (rate < 0) throw error('NotSupportedError', `${how}: Given frame rate is not supported.`); }
  if (N.canvasTainted(canvas)) throw error('SecurityError', `${how}: Canvas is not origin-clean.`);
  let timer = 0, seen = -1, last = -1e9;
  const every = !sent ? 0 : rate > 0 ? 1000 / rate : Infinity;
  const source = {
    kind: 'video', canvas, feed: N.feedNew(), rate: rate > 0 ? Math.min(rate, 60) : 60, size: () => [canvas.width, canvas.height],
    grab(now) {
      const n = N.canvasCount(canvas), time = N.now();
      // Nothing was ever drawn.
      if (n === 0 && !now) return;
      if (!now && (n === seen || seen >= 0 && time - last < every - 4) || !source.tracks.size) return;
      let r = null;
      try { r = N.feedFrom(source.feed, canvas); } catch { }
      if (!r?.[2]) return;
      seen = n; last = time;
      newFrame(source, r);
    },
    begin() {
      if (timer) return;
      const look = () => { source.grab(false); timer = source.tracks.size ? setTimeout(look, 15) : 0; };
      timer = setTimeout(look);
    },
    rest() { clearTimeout(timer); timer = 0; },
    stop() { source.rest(); N.feedDrop(source.feed); },
  };
  const m = new MediaStream();
  addTo(m, makeTrack(source, {}, CanvasCaptureMediaStreamTrack));
  return m;
}
if (N.isPage()) fill(cls('HTMLCanvasElement'), { captureStream(frameRequestRate = undefined) { if (!(this instanceof cls('HTMLCanvasElement'))) throw new TypeError('Illegal invocation'); return captureCanvas(this, frameRequestRate); } });

// -- streams from elements --
/** Gives the streams that were taken from an element their tracks. */
function captureTracks(e, only = undefined) {
  const s = media(e);
  if (!s.captures || s.ready === 0 || s.ended) return;
  if (!s.captured) {
    if (s.live) s.captured = s.live.stream.getTracks().filter((t) => t.readyState === 'live').map((t) => t.clone());
    else {
      const muted = !N.mediaClean(s.id), all = [];
      if (s.picture) all.push({ kind: 'video', feed: N.feedNew(), element: e, rate: 30, width: s.width, height: s.height, muted, stop() { N.feedDrop(this.feed); } });
      if (s.sound) { const [tap] = N.audio(['tap']); all.push({ kind: 'audio', tap, element: e, muted }); N.mediaListen(s.id, tap); }
      s.captured = all.map((source) => makeTrack(source));
    }
    captureFrame(e);
  }
  for (const m of only ? [only] : s.captures) for (const t of s.captured) if (addTo(m, t) && !only) setTimeout(() => N.fire(m, new MediaStreamTrackEvent('addtrack', { track: t })));
}
/** An element shows another picture. */
function captureFrame(e) {
  const s = media(e);
  for (const t of s.captured ?? []) {
    const { source, state } = trackOf(t);
    if (s.live || source.kind !== 'video' || state !== 'live') continue;
    const r = N.feedFrom(source.feed, e);
    if (r?.[2]) newFrame(source, r);
  }
}
/** The tracks end with what is played. */
function captureEnd(e) {
  const s = media(e), l = s.captured;
  s.captured = null;
  if (l?.length) setTimeout(() => {
    for (const t of l) endTrack(t, true);
    setTimeout(() => { for (const [m, t] of s.captures.map((m) => l.filter((t) => takeFrom(m, t)).map((t) => [m, t])).flat()) N.fire(m, new MediaStreamTrackEvent('removetrack', { track: t })); });
  });
}
if (N.isPage()) fill(cls('HTMLMediaElement'), {
  captureStream() {
    if (!isMedia(this)) throw new TypeError('Illegal invocation');
    const s = media(this), m = new MediaStream();
    (s.captures ??= []).push(m);
    captureTracks(this, m);
    return m;
  },
});

// -- streams in elements --
/** Plays a stream in an element, which `media(e).live` is about. */
function startStream(e, stream) {
  const s = media(e);
  const l = s.live = { stream, track: null, unwatch: null, base: 0, since: 0, shown: 0, ear: 0, taps: '', watching: [], waits: false, timer: 0 };
  const look = () => { if (s.live === l && !l.waits) { l.waits = true; queueMicrotask(() => { l.waits = false; if (s.live === l) updateLive(e); }); } };
  const watch = () => {
    l.watching.splice(0).forEach((f) => f());
    l.watching = stream.getTracks().map((t) => { const { watchers } = trackOf(t), f = (what) => { if (what !== 'frame') look(); }; watchers.add(f); return () => watchers.delete(f); });
    look();
  };
  const off = watchStream(stream, watch);
  l.stop = () => { off(); l.watching.splice(0).forEach((f) => f()); l.unwatch?.(); l.unwatch = null; clearInterval(l.timer); if (l.ear) N.hearing(l.ear, -1); s.live = null; };
  watch();
}
/** Where the clock of a stream is. It stands still while a script runs. */
function liveTime(l) {
  if (!l.since) return l.base;
  if (l.now === undefined) { l.now = l.base + (N.now() - l.since) / 1000; queueMicrotask(() => { l.now = undefined; }); }
  return l.now;
}
function showLive(e) {
  const s = media(e), l = s.live, { source, enabled } = trackOf(l.track);
  if (!source.frames || s.ready > 0 && s.paused && l.shown) return;
  N.feedShow(s.id, source.feed, !enabled);
  l.shown++;
  if (s.ready === 0) { updateLive(e); return; }
  if (s.width !== source.width || s.height !== source.height) { s.width = source.width; s.height = source.height; tell(e, 'resize'); }
  if (s.frames.length) {
    const time = N.now();
    for (const [, f] of s.frames.splice(0)) call(f, undefined, time, { presentationTime: time, expectedDisplayTime: time, width: s.width, height: s.height, mediaTime: liveTime(l), presentedFrames: l.shown, ...(source.time === undefined ? {} : { rtpTimestamp: source.time }) });
  }
}
/** Brings an element up to date with its stream. */
function updateLive(e) {
  const s = media(e), l = s.live;
  showControls(e);
  const tracks = l.stream.getTracks().filter((t) => t.readyState === 'live');
  const video = isVideo(e) ? tracks.find((t) => t.kind === 'video') ?? null : null, sounds = tracks.filter((t) => t.kind === 'audio'), over = !(isVideo(e) ? tracks : sounds).length;
  if (video !== l.track) {
    l.unwatch?.(); l.unwatch = null;
    l.track = video;
    if (video) { l.unwatch = watchTrack(video, (what) => { if (what === 'frame' || what === 'enabled') showLive(e); }); l.shown = 0; if (trackOf(video).source.frames) { showLive(e); if (s.ready === 0) return; } }
  }
  if (s.ready === 0 && (video ? trackOf(video).source.frames : sounds.length)) {
    s.ready = 4; s.ended = false; s.picture = !!video; s.sound = sounds.length > 0;
    s.duration = Infinity; tell(e, 'durationchange');
    if (video) { s.width = trackOf(video).source.width; s.height = trackOf(video).source.height; tell(e, 'resize'); }
    tell(e, 'loadedmetadata');
    captureTracks(e);
    s.begun = true; tell(e, 'loadeddata'); setTimeout(() => holdLoad(s, false));
    tell(e, 'canplay');
    if (!s.paused) tellPlaying(e);
    tell(e, 'canplaythrough');
    if (s.autoplaying && s.paused && e.autoplay) { s.paused = false; tell(e, 'play'); tellPlaying(e); }
  }
  if (s.ready > 0 && over && !s.ended && !l.ending) {
    // Nothing more will come.
    l.ending = true;
    setTimeout(() => {
      l.ending = false;
      if (s.live !== l || s.ended || l.stream.getTracks().some((t) => t.readyState === 'live' && (isVideo(e) || t.kind === 'audio'))) return;
      l.base = liveTime(l); l.since = 0; l.now = undefined; clearInterval(l.timer);
      s.ended = true;
      s.duration = l.base;
      captureEnd(e);
      const paused = s.paused;
      s.paused = true;
      N.fire(e, 'durationchange'); N.fire(e, 'timeupdate');
      if (!paused) N.fire(e, 'pause');
      N.fire(e, 'ended');
    });
  } else if (s.ended && !over) { s.ended = false; s.duration = Infinity; tell(e, 'durationchange'); captureTracks(e); }
  const go = !s.paused && s.ready > 0 && !s.ended;
  if (go !== l.since > 0) {
    l.base = liveTime(l); l.since = go ? N.now() : 0; l.now = undefined;
    clearInterval(l.timer);
    if (go) {
      l.timer = setInterval(() => tell(e, 'timeupdate'), 250);
      s.shown = s.id; N.mediaControl(s.id, 'hidden', 0);
      if (l.track) showLive(e);
      if (l.base === 0) setTimeout(() => { if (l.since) tell(e, 'timeupdate'); }, 20);
    }
  }
  const taps = go ? sounds.filter((t) => t.enabled).map((t) => trackOf(t).source.tap) : [];
  if (`${taps}` !== l.taps) {
    if (l.ear) N.hearing(l.ear, -1);
    l.taps = `${taps}`;
    l.ear = taps.length ? N.hear(taps, 0) : 0;
  }
  if (l.ear) N.hearing(l.ear, e.muted ? 0 : s.volume);
}

// -- devices --
/** What the user has agreed to: `prompt`, `granted` or `denied`. */
/** The cameras and microphones that pages were let use. */
let devicesUsed = [];
const isCapturing = () => (devicesUsed = devicesUsed.filter((s) => s.tracks?.size ?? s.tracks?.length)).length > 0;
const consent = { camera: 'prompt', microphone: 'prompt', geolocation: 'prompt', notifications: 'prompt', push: 'prompt', midi: 'prompt', 'clipboard-read': 'prompt', 'clipboard-write': 'granted', 'screen-wake-lock': 'granted', 'idle-detection': 'prompt', accelerometer: 'granted', gyroscope: 'granted', magnetometer: 'granted', 'background-sync': 'granted', 'background-fetch': 'granted', 'persistent-storage': 'prompt', 'payment-handler': 'granted', 'storage-access': 'granted', 'top-level-storage-access': 'prompt', 'window-management': 'prompt', 'local-fonts': 'prompt', 'display-capture': 'prompt', 'periodic-background-sync': 'denied', 'speaker-selection': 'prompt', 'keyboard-lock': 'prompt', 'pointer-lock': 'prompt', 'captured-surface-control': 'prompt', 'local-network-access': 'prompt', 'web-app-installation': 'prompt', nfc: 'prompt' };
function setConsent(k, state) { if (consent[k] === state) return; consent[k] = state; for (const s of permissionsSeen) if (s.name === k) queueMicrotask(() => N.fire(s, 'change')); }
register('setConsent', setConsent);
/** Opens cameras and microphones, for scripts and for buttons. */
let mediaFor;
const newId = () => ++questionId;
/** What to do when there is news from a camera, microphone, recorder or the user. */
const captureSinks = new Map();
register('captureNews', (id) => { captureSinks.get(id)?.(); });
let questionId = 0x40000000;
/** Asks the user whether a page may use something; `what` it wants to do is said
 * in other words if that is given. */
async function askFor(kinds, what = undefined) {
  if (kinds.some((k) => consent[k] === 'denied')) return false;
  const open = kinds.filter((k) => consent[k] !== 'granted');
  if (!open.length) return true;
  const id = ++questionId;
  const yes = await new Promise((f) => { captureSinks.set(id, () => f(N.consented(id))); N.consent(id, `${origin()} ${what ?? `wants to use your ${open.join(' and ')}`}.\n\nAllow that?`); });
  captureSinks.delete(id);
  // Only what was agreed to is remembered, so that pages may ask again.
  if (yes) for (const k of open) setConsent(k, 'granted');
  return yes;
}
/** A name for a device that only makes sense to this origin. */
function deviceKey(id) {
  let out = '';
  for (let k = 0; k < 4; k++) {
    let h = 0x811c9dc5 ^ Math.imul(k, 0x9e3779b9);
    for (const c of `${origin()}\n${id}\n${k}`) h = Math.imul(h ^ c.charCodeAt(0), 0x01000193);
    for (let j = 0; j < 2; j++) { h = Math.imul(h ^ h >>> 15, 0x2c1b3c6d); out += (h >>> 0).toString(16).padStart(8, '0'); }
  }
  return out;
}
const groupSalt = uuid();
function listDevices(video) {
  const l = N.devices(video), out = [];
  for (let i = 0; i < l.length; i += 2) out.push({ native: l[i], id: deviceKey(l[i] + video), label: l[i + 1], group: deviceKey(`${groupSalt} ${l[i + 1]}`) });
  return out;
}
/** Opens a device and gives a track of it. */
async function openDevice(kind, d, chosen, more = {}) {
  const source = { kind, device: d.native, deviceId: d.id, groupId: d.group, label: d.label };
  if (kind === 'audio') {
    const [tap] = N.audio(['tap']), id = N.feedNew();
    source.tap = tap; source.feed = id;
    N.microphoneOpen(id, tap, d.native);
    captureSinks.set(id, () => { for (const t of [...source.tracks]) endTrack(t, true); });
    source.stop = () => { captureSinks.delete(id); N.microphoneClose(id); N.feedDrop(id); };
    return makeTrack(source, { chosen });
  }
  Object.assign(source, { most: [1920, 1080], frames: 0, feed: 0 }, more);
  source.stop = () => { if (source.feed) { source.before = givenBy(source); captureSinks.delete(source.feed); N.feedDrop(source.feed); } };
  source.change = (c) => {
    if (source.feed && source.width === c.width && source.height === c.height && source.rate === c.frameRate) return Promise.resolve();
    if (source.feed && source.width === c.width && source.height === c.height && c.frameRate <= source.full) { N.feedRate(source.feed, source.rate = c.frameRate); return Promise.resolve(); }
    source.stop();
    source.rate = source.full = c.frameRate;
    const id = source.feed = N.feedNew(), first = Promise.withResolvers();
    captureSinks.set(id, () => {
      const r = N.feedTake(id);
      if (r === false) { first.reject(error('NotReadableError', 'Could not start video source')); for (const t of [...source.tracks ?? []]) endTrack(t, true); }
      if (!r) return;
      if (source.tracks) newFrame(source, r); else { [source.width, source.height] = r; source.frames = 1; }
      first.resolve();
    });
    N.cameraOpen(id, d.native, c.width, c.height, c.frameRate);
    return first.promise;
  };
  await source.change(chosen);
  return makeTrack(source, { chosen: { resizeMode: chosen.resizeMode } });
}
if (N.isPage() && global.isSecureContext) {
  const info = new WeakMap(), infoOf = (d) => { const i = info.get(d); if (!i) throw new TypeError('Illegal invocation'); return i; };
  class MediaDeviceInfo {
    constructor(key = 0) { secret(key); }
    get deviceId() { return infoOf(this).id; } get kind() { return infoOf(this).kind; } get label() { return infoOf(this).label; } get groupId() { return infoOf(this).group; }
    toJSON() { const { id, kind, label, group } = infoOf(this); return { deviceId: id, kind, label, groupId: group }; }
  }
  class InputDeviceInfo extends MediaDeviceInfo {
    getCapabilities() { const { id, kind, label, group } = infoOf(this); return label ? capabilitiesOf({ kind: kind === 'audioinput' ? 'audio' : 'video', device: id, deviceId: id, groupId: group, most: [1920, 1080] }, id) : {}; }
  }
  expose('MediaDeviceInfo', MediaDeviceInfo); expose('InputDeviceInfo', InputDeviceInfo);
  const inert = () => error('InvalidStateError', 'Invalid state');
  const getUserMedia = async (constraints) => {
    const how = "Failed to execute 'getUserMedia' on 'MediaDevices'", c = dictionary(constraints, 'MediaStreamConstraints');
    const read = (n) => { const v = c[n]; return typeof v === 'object' && v ? readConstraints(v, how) : v ? { given: {}, sets: [[]] } : null; };
    const audio = read('audio'), video = read('video');
    if (!audio && !video) throw new TypeError(`${how}: At least one of audio and video must be requested`);
    if (!N.isActive()) throw inert();
    if (audio && !N.allows('microphone') || video && !N.allows('camera')) throw error('NotAllowedError', 'Permission denied');
    const wanted = [];
    for (const [kind, set] of [['audio', audio], ['video', video]]) {
      if (!set) continue;
      const l = listDevices(kind === 'video');
      if (!l.length) throw error('NotFoundError', 'Requested device not found');
      const ideal = manyOf(set.sets[0].find(([n]) => n === 'deviceId')?.[1].ideal);
      let found = null, last = null;
      for (const d of l.sort((a, b) => ideal.includes(b.id) - ideal.includes(a.id))) {
        const s = { kind, device: d.native, deviceId: d.id, groupId: d.group, most: [1920, 1080] };
        try { found = [kind, d, choose(kind, set, capabilitiesOf(s, d.id), s), set.given]; break; } catch (e) { last ??= e; }
      }
      if (!found) throw last;
      wanted.push(found);
    }
    if (!await askFor([audio && 'microphone', video && 'camera'].filter(Boolean))) throw error('NotAllowedError', 'Permission denied');
    const m = new MediaStream();
    for (const [kind, d, chosen, given] of wanted) {
      let t;
      try { t = await openDevice(kind, d, chosen); } catch (e) { for (const t of m.getTracks()) t.stop(); throw e; }
      trackOf(t).constraints = given;
      devicesUsed.push(trackOf(t).source);
      addTo(m, t);
      opened.add(kind === 'video' ? 'camera' : 'microphone');
    }
    return m;
  };
  mediaFor = getUserMedia;
  /** What this page has used, and so may know by name. */
  const opened = new Set();
  class MediaDevices extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    async enumerateDevices() {
      // Nobody is there to be answered.
      if (!N.isActive()) return new Promise(() => {});
      const out = [];
      for (const [kind, name] of [['audioinput', 'microphone'], ['videoinput', 'camera']]) {
        if (!N.allows(name)) continue;
        const l = listDevices(kind === 'videoinput');
        // Without permission, only whether there are any.
        for (const d of consent[name] === 'granted' && opened.has(name) ? l : l.slice(0, 1).map(() => ({ id: '', label: '', group: '' }))) { const o = new InputDeviceInfo(SECRET); info.set(o, { kind, ...d }); out.push(o); }
      }
      return out;
    }
    setCaptureHandleConfig(config = undefined) {
      const how = "Failed to execute 'setCaptureHandleConfig' on 'MediaDevices'", { exposeOrigin = false, handle = '', permittedOrigins = [] } = dictionary(config, 'CaptureHandleConfig');
      if (global.top !== global) throw error('InvalidStateError', `${how}: Can only be called from the top-level document.`);
      if (`${handle}`.length > 1024) throw new TypeError(`${how}: handle length exceeds 1024 16-bit characters.`);
      const l = sequence(permittedOrigins, 'permittedOrigins').map((x) => `${x}`);
      if (l.includes('*') && l.length > 1) throw error('NotSupportedError', `${how}: Wildcard only valid in isolation.`);
      if (l.some((x) => x !== '*' && (URL.parse(x)?.origin ?? 'null') === 'null')) throw error('NotSupportedError', `${how}: Invalid origin encountered.`);
    }
    getSupportedConstraints() { return Object.fromEntries([...NUMBERS, ...WORDS, ...FLAGS].sort().map((n) => [n, true])); }
    getUserMedia(constraints = undefined) { return getUserMedia(constraints); }
    async getDisplayMedia(options = undefined) {
      const how = "Failed to execute 'getDisplayMedia' on 'MediaDevices'", o = dictionary(options, 'DisplayMediaStreamOptions');
      if (N.activation() !== 2 && !N.pretends()) throw error('InvalidStateError', `${how}: getDisplayMedia() requires transient activation (user gesture).`);
      if (o.video === false) throw new TypeError(`${how}: video must be requested`);
      const c = readConstraints(typeof o.video === 'object' && o.video || {}, how);
      if (c.given.advanced || c.sets[0].some(([, w]) => w.exact !== undefined || w.min !== undefined)) throw new TypeError(`${how}: Neither exact, min nor advanced constraints are allowed.`);
      if (!N.isActive()) throw inert();
      if (!N.allows('display-capture')) throw error('NotAllowedError', `${how}: Access to the feature "display-capture" is disallowed by permissions policy.`);
      const id = ++questionId;
      const yes = await new Promise((f) => { captureSinks.set(id, () => f(N.consented(id))); N.consent(id, `${origin()} wants to see everything on your screen.\n\nAllow that?`); });
      captureSinks.delete(id);
      if (!yes) throw error('NotAllowedError', 'Permission denied');
      const most = [Math.round(screen.width * devicePixelRatio), Math.round(screen.height * devicePixelRatio)];
      const source = { kind: 'video', device: 'screen', most }, chosen = choose('video', c, capabilitiesOf(source, ''), source);
      const w = c.sets[0].find(([n]) => n === 'width'), h = c.sets[0].find(([n]) => n === 'height');
      if (!w && !h) [chosen.width, chosen.height] = most;
      const t = await openDevice('video', { native: 'screen', id: 'screen:0:0', label: 'screen:0:0' }, chosen, { most, shares: { cursor: 'always', displaySurface: 'monitor', logicalSurface: true } });
      trackOf(t).constraints = c.given;
      const m = new MediaStream();
      addTo(m, t);
      return m;
    }
  }
  N.handlers(MediaDevices.prototype, ['devicechange']);
  expose('MediaDevices', MediaDevices);
  const devices = new MediaDevices(SECRET);
  const old = (name, args) => { need(args, 3, name, 'Navigator'); const [c, good, bad] = args; getUserMedia(c).then((m) => call(good, undefined, m), (e) => call(bad, undefined, e)); };
  extend(Object.getPrototypeOf(navigator), {
    get mediaDevices() { return devices; },
    getUserMedia(constraints, successCallback, errorCallback) { old('getUserMedia', arguments); },
    webkitGetUserMedia(constraints, successCallback, errorCallback) { old('webkitGetUserMedia', arguments); },
  });

  class ImageCapture {
    #t;
    constructor(track) {
      const how = "Failed to construct 'ImageCapture'";
      if (!arguments.length) throw new TypeError(`${how}: 1 argument required, but only 0 present.`);
      if (!streamTracks.has(track)) throw new TypeError(`${how}: parameter 1 is not of type 'MediaStreamTrack'.`);
      if (track.kind !== 'video') throw error('NotSupportedError', `${how}: Cannot create an ImageCapturer from a non-video Track.`);
      this.#t = track;
    }
    get track() { return this.#t; }
    #ready() { const s = trackOf(this.#t); if (s.state !== 'live' || !s.enabled || s.muted) throw error('InvalidStateError', 'The associated Track is in an invalid state.'); return s; }
    async grabFrame() {
      const { source } = this.#ready();
      if (!source.frames) await new Promise((f, bad) => { const off = watchTrack(this.#t, (what) => { if (what === 'frame') { off(); f(); } else if (what === 'ended') { off(); bad(error('UnknownError', 'The track has ended.')); } }); });
      else source.grab?.(false);
      const b = N.feedBitmap(source.feed);
      if (!b) throw error('UnknownError', 'No frame.');
      return b;
    }
    async #size() { const { source: s } = this.#ready(); await Promise.resolve(); return s.size?.() ?? [s.width, s.height]; }
    async getPhotoCapabilities() { const [w, h] = await this.#size(), range = (v) => ({ max: v, min: v, step: 1 }); return { fillLightMode: [], imageHeight: range(h), imageWidth: range(w), redEyeReduction: 'never' }; }
    async getPhotoSettings() { const [imageWidth, imageHeight] = await this.#size(); return { imageHeight, imageWidth }; }
    async takePhoto(photoSettings = undefined) {
      const o = dictionary(photoSettings, 'PhotoSettings');
      this.#ready();
      if (o.redEyeReduction) throw error('NotSupportedError', 'redEyeReduction is not supported.');
      for (const n of ['imageHeight', 'imageWidth']) if (o[n] !== undefined && !(+o[n] > 0 && isFinite(o[n]))) throw error('NotSupportedError', `${n} is not supported.`);
      if (o.fillLightMode !== undefined) {
        if (!['auto', 'off', 'flash'].includes(`${o.fillLightMode}`)) throw new TypeError(`The provided value '${o.fillLightMode}' is not a valid enum value of type FillLightMode.`);
        throw error('NotSupportedError', 'Unsupported fillLightMode');
      }
      const b = await this.grabFrame(), c = new OffscreenCanvas(b.width, b.height);
      c.getContext('bitmaprenderer').transferFromImageBitmap(b);
      return c.convertToBlob({ type: 'image/png' });
    }
  }
  expose('ImageCapture', ImageCapture);
}

// ---- buttons that ask for a permission -----------------------------------

{
  const states = new WeakMap(), SETTLES = 500;
  const stateOf = (e) => { let s = states.get(e); if (!s) states.set(e, s = { value: null, error: null, wants: null, since: 0, told: undefined, first: null, watch: 0 }); return s; };
  const INVALID = /^(inline|contents|inline-table|table.*|ruby.*|block ruby|.*list-item|none)$/;
  const numbers = (c) => { const m = /^rgba?\((\d+), (\d+), (\d+)(?:, ([\d.]+))?\)$/.exec(c); return m ? [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]] : null; };
  const light = (c) => { const [r, g, b] = c.map((v) => (v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  /** Whether the user can see what the button is. */
  const isPlain = (e) => {
    const s = getComputedStyle(e), size = parseFloat(s.fontSize), a = numbers(s.color), b = numbers(s.backgroundColor);
    if (INVALID.test(s.display) || !(size >= 13 && size <= 48)) return false;
    if (a?.[3] !== 1 || b?.[3] !== 1) return false;
    const [x, y] = [light(a.slice(0, 3)), light(b.slice(0, 3))];
    if ((Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05) < 3) return false;
    for (let p = e; (p = p.parentElement);) { const s = getComputedStyle(p); if (s.maskImage !== 'none' || +s.opacity < 1) return false; }
    return true;
  };
  /** Why the button does nothing now, or an empty string. */
  const why = (e) => {
    if (!e.isConnected) return 'unsuccessful_registration';
    if (e.localName === 'install' && global.top !== global) return 'illegal_subframe';
    if (!isPlain(e)) return 'style_invalid';
    return performance.now() - stateOf(e).since < SETTLES ? 'recently_attached' : '';
  };
  const check = (e) => {
    const s = stateOf(e), now = why(e);
    if (now === 'recently_attached' || now === s.told) return;
    s.told = now;
    N.fire(e, 'validationstatuschange');
  };
  const locate = (e) => {
    const s = stateOf(e), done = (value, bad) => { s.value = value; s.error = bad; N.fire(e, 'location'); };
    const g = devicePart().geolocation, precise = { enableHighAccuracy: /^precise$/i.test(e.getAttribute('accuracymode') ?? '') };
    if (s.watch) { g.clearWatch(s.watch); s.watch = 0; }
    if (e.hasAttribute('watch')) s.watch = g.watchPosition((p) => done(p, null), (f) => done(null, f), precise);
    else g.getCurrentPosition((p) => done(p, null), (f) => done(null, f), precise);
  };
  register('askersCame', (list) => {
    for (const e of list) {
      const s = stateOf(e);
      s.since = performance.now();
      s.told = undefined;
      if (e.localName === 'geolocation') { s.first ??= consent.geolocation; if (e.hasAttribute('autolocate') && consent.geolocation === 'granted') locate(e); }
      if (e.localName === 'geolocation' || e.localName === 'install') setTimeout(() => { if (e.isConnected) check(e); }, SETTLES + 20);
    }
  });
  /** What pages want, without what could make the user's answer useless. */
  const gently = (set) => Object.fromEntries(Object.entries(set).map(([k, v]) => [k, typeof v === 'object' && v && !Array.isArray(v) ? v.ideal ?? v.exact ?? v.max ?? v.min : v]).filter(([, v]) => v !== undefined).map(([k, v]) => [k, { ideal: v }]));
  const KINDS = { camera: ['video'], microphone: ['audio'], usermedia: ['audio', 'video'] };
  register('askerClicked', async (e, byUser) => {
    const s = stateOf(e), name = e.localName;
    if (name === 'install' || byUser && why(e)) return;
    const over = (type, bad) => { s.error = bad; N.fire(e, type); };
    if (!byUser) { if (name !== 'geolocation') over('error', error('InvalidStateError', 'The element was not clicked by the user.')); return; }
    if (name === 'geolocation') { const was = consent.geolocation; locate(e); if (was === 'prompt') N.fire(e, 'promptaction'); return; }
    if (!global.isSecureContext) return over('error', error('NotAllowedError', 'Only secure origins are allowed.'));
    const wants = {};
    for (const k of KINDS[name]) { const w = name === 'usermedia' ? s.wants?.[k] : s.wants; if (name !== 'usermedia' || !s.wants || w) wants[k] = w ? gently(w) : true; }
    try {
      const m = await mediaFor(wants);
      s.error = null;
      s.value = name === 'usermedia' ? m : m.getTracks()[0];
      N.fire(e, name === 'usermedia' ? 'stream' : 'track');
    } catch (f) { s.value = null; over(f.name === 'NotAllowedError' ? 'cancel' : 'error', f); }
  });
  const define = (tag, name, members, events) => {
    const C = global[name], own = (e) => { if (!(e instanceof C)) throw illegal(); return stateOf(e); };
    extend(C.prototype, members(own));
    N.handlers(C.prototype, events);
  };
  const object = (v) => { if (v !== undefined && v !== null && typeof v !== 'object' && !callable(v)) throw new TypeError("Failed to execute 'setConstraints': The provided value is not of type 'MediaTrackConstraintSet'."); return v ?? {}; };
  for (const [tag, name] of [['camera', 'HTMLCameraElement'], ['microphone', 'HTMLMicrophoneElement']]) define(tag, name, (own) => ({
    get track() { return own(this).value; }, get error() { return own(this).error; },
    setConstraints(constraints = {}) { own(this).wants = { ...object(constraints) }; },
  }), ['track', 'cancel', 'error']);
  define('usermedia', 'HTMLUserMediaElement', (own) => ({
    get stream() { return own(this).value; }, get error() { return own(this).error; },
    setConstraints(constraints = {}) { const { audio, video } = object(constraints), s = own(this); s.wants = { audio: audio && { ...object(audio) }, video: video && { ...object(video) } }; if (!audio && !video) s.wants = null; },
  }), ['stream', 'cancel', 'error']);
  define('geolocation', 'HTMLGeolocationElement', (own) => ({
    get position() { return own(this).value; }, get error() { return own(this).error; },
    get isValid() { own(this); return why(this) === ''; }, get invalidReason() { own(this); return why(this); },
    get initialPermissionStatus() { return own(this).first ?? consent.geolocation; }, get permissionStatus() { own(this); return consent.geolocation; },
  }), ['location', 'promptaction', 'promptdismiss', 'validationstatuschange']);
  define('install', 'HTMLInstallElement', (own) => ({ get isValid() { own(this); return why(this) === ''; }, get invalidReason() { own(this); return why(this); } }), ['validationstatuschange']);
}
