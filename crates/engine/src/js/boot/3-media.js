// ---- sound and video -----------------------------------------------------

class MediaError { #c; #m; constructor(key = 0, c, m = '') { secret(key); this.#c = c; this.#m = m; } get code() { return this.#c; } get message() { return this.#m; } }
constants(MediaError, { MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 });
expose('MediaError', MediaError);
class TimeRanges {
  #l;
  constructor(key = 0, list = []) { secret(key); this.#l = list; }
  get length() { return this.#l.length / 2; }
  #at(name, i, args) {
    need(args, 1, name, 'TimeRanges');
    i = i >>> 0;
    if (i >= this.length) throw error('IndexSizeError', `Failed to execute '${name}' on 'TimeRanges': The index provided (${i}) is greater than or equal to the maximum bound (${this.length}).`);
    return i;
  }
  start(i) { return this.#l[this.#at('start', i, arguments) * 2]; }
  end(i) { return this.#l[this.#at('end', i, arguments) * 2 + 1]; }
}
expose('TimeRanges', TimeRanges);
/** Adds a stretch of time to a list of ranges. */
const addRange = (l, a, b) => {
  const out = [];
  for (let i = 0; i < l.length; i += 2) {
    if (l[i + 1] < a - 0.01 || l[i] > b + 0.01) out.push([l[i], l[i + 1]]);
    else { a = Math.min(a, l[i]); b = Math.max(b, l[i + 1]); }
  }
  out.push([a, b]);
  return out.sort((x, y) => x[0] - y[0]).flat();
};

const [EMPTY, IDLE, LOADING, NO_SOURCE] = [0, 1, 2, 3];
const mediaState = new WeakMap(), playing = new Map();
/** The state of an element. `turn` counts loads, so that what belongs to an older one is left alone. */
const media = (e) => {
  let s = mediaState.get(e);
  if (!s) {
    mediaState.set(e, s = {
      id: 0, turn: 0, shown: 0, until: Infinity, holds: false, network: EMPTY, ready: 0, error: null, src: '', object: null, source: null, stop: null,
      paused: true, autoplaying: true, seeking: false, seekFrame: -1, target: 0, start: 0, ended: false, complete: false, begun: false,
      duration: NaN, width: 0, height: 0, sound: false, picture: false, played: [], from: 0,
      element: e, live: null, captures: null, captured: null,
      volume: 1, muted: null, rate: 1, defaultRate: 1, pitch: true, waiting: [], timer: 0, told: 0, frames: [],
    });
    // Selectors ask for some of it.
    for (const k of ['paused', 'seeking', 'ready', 'network']) {
      let v = s[k];
      Object.defineProperty(s, k, { get: () => v, set(to) { if (v === to) return; v = to; showPlaying(e, s); } });
    }
  }
  return s;
};
/** `:playing`, `:muted`, `:seeking`, `:stalled` and `:buffering`, as in `selector.rs`. */
function showPlaying(e, s) {
  const waits = !s.paused && s.network === LOADING && s.ready < 3;
  N.setFlags(e, 0b111101 << 6, !s.paused << 6 | e.muted << 8 | s.seeking << 9 | (waits && s.stuck) << 10 | waits << 11);
}
const isStream = (o) => o !== null && streamLists.has(o);
const isVideo = (e) => e instanceof cls('HTMLVideoElement');
/** Fires an event at an element in a task, unless another file is loaded by then. */
const tell = (e, type, owner = e) => { const s = media(owner), turn = s.turn; setTimeout(() => { if (s.turn === turn) N.fire(e, type); }); };
const toVolume = (e) => { const s = media(e); if (s.id) N.mediaControl(s.id, 'volume', e.muted ? 0 : s.volume); showControls(e); showPlaying(e, s); tell(e, 'volumechange'); };
/** Keeps the page from being loaded for as long as it is not known what an element shows. */
function holdLoad(s, on) { if (on && s.lazy) return; if (!!s.holds !== on) { s.holds = on; N.holdLoad(on ? 1 : -1); } }
const now = (s) => s.live ? liveTime(s.live) : s.seeking ? s.target : s.id && s.ready > 0 ? N.mediaState(s.id)[0] : s.start;
const settlePlay = (s, reason) => { for (const w of s.waiting.splice(0)) if (reason === undefined) w.resolve(); else w.reject(reason); };

/** The load algorithm: gives up what there is and begins anew. */
function loadMedia(e) {
  const s = media(e);
  const old = s.network;
  s.stop?.(); s.stop = null;
  if (s.waiting.length) { const list = { waiting: s.waiting.splice(0) }; setTimeout(() => settlePlay(list, error('AbortError', 'The play() request was interrupted by a new load request.'))); }
  s.turn++;
  if (old === LOADING || old === IDLE) tell(e, 'abort');
  if (old !== EMPTY) {
    tell(e, 'emptied');
    if (s.source) closeSource(s.source);
    if (s.ready > 0 && now(s) !== 0) tell(e, 'timeupdate');
    dropPlayer(s);
    forgetCues(e);
    s.paused = true;
  }
  s.network = EMPTY;
  if (!isStream(s.object)) s.rate = s.defaultRate;
  s.error = null;
  s.autoplaying = true;
  chooseMedia(e);
}
function dropPlayer(s) {
  s.live?.stop();
  if (s.captured) captureEnd(s.element);
  if (s.id) { N.mediaDrop(s.id); playing.delete(s.id); }
  clearTimeout(s.timer);
  Object.assign(s, { id: 0, ready: 0, seeking: false, start: 0, ended: false, complete: false, begun: false, duration: NaN, width: 0, height: 0, sound: false, picture: false, played: [], source: null, timer: 0 });
}

/** The resource selection algorithm. */
function chooseMedia(e) {
  const s = media(e), turn = s.turn;
  s.network = NO_SOURCE;
  s.last = false;
  s.watch?.disconnect(); s.watch = null;
  s.wake = null;
  s.lazy = N.attribute(e, 'loading')?.toLowerCase() === 'lazy';
  // The address may be revoked right after this.
  const held = N.attribute(e, 'src'), named = held ? sourceUrls.get(N.resolve(held)?.[HREF])?.deref() : undefined;
  holdLoad(s, true);
  const go = () => {
    if (s.turn !== turn) return;
    const src = N.attribute(e, 'src');
    if (s.object === null && src === null && ![...e.children].some((c) => c instanceof cls('HTMLSourceElement'))) { s.network = EMPTY; holdLoad(s, false); return; }
    if (s.wake === null && N.defers(e)) { s.lazy = true; holdLoad(s, false); s.wake = go; return; }
    s.wake = null;
    s.network = LOADING;
    tell(e, 'loadstart');
    const none = (why) => {
      if (s.turn !== turn) return;
      dropPlayer(s);
      s.error = new MediaError(SECRET, 4, why);
      s.network = NO_SOURCE;
      setTimeout(() => {
        if (s.turn !== turn) return;
        N.fire(e, 'error');
        settlePlay(s, error('NotSupportedError', 'Failed to load because no supported source was found.'));
        holdLoad(s, false);
      });
    };
    if (s.object !== null) { s.src = ''; startMedia(e, null, s.object, none); return; }
    if (src !== null) {
      const p = src === '' ? null : N.resolve(src);
      if (!p) { none('MEDIA_ELEMENT_ERROR: Empty src attribute'); return; }
      s.src = p[HREF];
      startMedia(e, s.src, src === held && named || null, none);
      return;
    }
    // The place among the children, which stays where it is as they come and go.
    let before = null, after = e.firstChild;
    const follow = (records) => {
      for (const r of records) {
        for (const n of r.removedNodes) { if (n === before) before = r.previousSibling; if (n === after) after = r.nextSibling; }
        if (r.addedNodes.length && r.previousSibling === before && r.nextSibling === after) after = r.addedNodes[0];
      }
    };
    s.watch = new MutationObserver(follow);
    s.watch.observe(e, { childList: true });
    const next = () => {
      if (s.turn !== turn) return;
      follow(s.watch.takeRecords());
      let c = after;
      while (c && !(c instanceof cls('HTMLSourceElement'))) c = c.nextSibling;
      if (!c) { before = e.lastChild; after = null; s.network = NO_SOURCE; s.last = true; s.next = next; setTimeout(() => { if (s.last) holdLoad(s, false); }); return; }
      s.network = LOADING;
      s.last = false;
      holdLoad(s, true);
      before = c; after = c.nextSibling;
      const url = N.attribute(c, 'src'), type = N.attribute(c, 'type'), query = N.attribute(c, 'media');
      const p = url ? N.resolve(url) : null;
      const bad = () => { if (s.turn !== turn) return; dropPlayer(s); if (c.parentNode === e) tell(c, 'error', e); queueMicrotask(next); };
      if (query && !N.matchMedia(query) || !p || type && !N.canPlay(type, false)) { bad(); return; }
      s.src = p[HREF];
      s.network = LOADING;
      startMedia(e, s.src, null, bad);
    };
    next();
  };
  queueMicrotask(go);
}
let lazyWatcher = null;
/** Waits for an element with `loading=lazy` to come near the viewport. */
register('watchLazy', (e) => {
  lazyWatcher ??= new IntersectionObserver((l) => {
    for (const { target, isIntersecting } of l) {
      if (!isIntersecting) continue;
      lazyWatcher.unobserve(target);
      N.wakeLazy(target);
      if (isMedia(target)) media(target).wake?.();
    }
  }, { rootMargin: '1250px', scrollMargin: '1250px' });
  lazyWatcher.unobserve(e);
  lazyWatcher.observe(e);
});

function startMedia(e, url, object, fail) {
  const s = media(e), turn = s.turn;
  if (sourceHandles.has(object) && (sourceHandles.get(object).gone || sourceHandles.get(object).loaded)) { fail('The media source is in use.'); return; }
  s.id = N.mediaNew(e);
  if (s.tap !== undefined) N.audio(['divert', s.tap, s.id]);
  playing.set(s.id, e);
  partsRun[16]?.again?.(e);
  N.mediaControl(s.id, 'volume', e.muted ? 0 : s.volume);
  N.mediaControl(s.id, 'rate', s.rate);
  if (N.attribute(e, 'poster')) N.mediaControl(s.id, 'hidden', 1);
  const source = object ?? sourceUrls.get(url)?.deref();
  if (source instanceof MediaSource) {
    if (sourceState(source).state !== 'closed') { fail('The media source is in use.'); return; }
    s.source = source;
    holdLoad(s, false);
    openSource(source, e);
    return;
  }
  if (sourceHandles.has(object)) { s.source = object; holdLoad(s, false); joinSource(object, e); return; }
  if (isStream(object)) { s.stop = () => s.live?.stop(); startStream(e, object); return; }
  if (object instanceof Blob) url = URL.createObjectURL(object);
  const begin = () => {
    s.begin = null;
    s.network = LOADING;
    const cross = N.attribute(e, 'crossorigin');
    const p = N.resolve(url), same = p[ORIGIN] === origin() || p[PROTOCOL] === 'data:' || p[PROTOCOL] === 'blob:';
    s.unread = !same && cross === null;
    N.mediaControl(s.id, 'clean', s.unread ? 0 : 1);
    let last = 0, any = false;
    const bytes = (b) => {
      if (s.turn !== turn) return;
      any = true;
      if (!feedMedia(e, 0, b, 0, 0, Infinity, false)[0]) {
        s.stop?.(); s.stop = null;
        if (s.ready > 0) breakMedia(e, 3, 'The file is damaged.'); else fail('The file cannot be played.');
        return;
      }
      if (N.now() - last > 350) { last = N.now(); tell(e, 'progress'); }
      updateMedia(e);
    };
    const end = (err) => {
      if (s.turn !== turn) return;
      s.stop = null;
      if (s.ready === 0 && s.id === 0) return;
      if (err || !any) { if (s.duration !== s.duration) fail('The file could not be loaded.'); else breakMedia(e, 2, 'The connection was lost.'); return; }
      if (s.duration !== s.duration && !s.sound && !s.picture) { fail('The file cannot be played.'); return; }
      s.complete = true;
      N.mediaControl(s.id, 'complete', 1);
      const l = N.mediaBuffered(s.id);
      if (s.duration === Infinity && l.length) setDuration(e, l[l.length - 1]);
      tell(e, 'progress');
      setTimeout(() => { if (s.turn === turn && s.network === LOADING) { s.network = IDLE; N.fire(e, 'suspend'); } });
      updateMedia(e);
    };
    const headers = [['accept', '*/*']];
    s.stop = load({ parts: N.url(url), method: 'GET', headers, body: null, mode: cross === null ? 'no-cors' : 'cors', credentials: cross === 'use-credentials' || cross === null ? 'include' : 'same-origin', live: true, media: true, destination: e instanceof HTMLAudioElement ? 'audio' : 'video' }, (err, r) => {
      if (s.turn !== turn) return;
      if (err || r.status >= 400) { end(true); return; }
      if (r.feed) { r.feed((err, b) => { if (err) end(true); else if (b) bytes(new Uint8Array(b)); else end(); }); return; }
      const b = r.bytes ?? r.bytesFor;
      if (b?.length) bytes(b);
      end();
    });
  };
  if (e.preload === 'none' && !e.autoplay && s.paused && !/^blob:/i.test(url)) { s.network = IDLE; s.begin = begin; tell(e, 'suspend'); setTimeout(() => { if (s.turn === turn) holdLoad(s, false); }); } else begin();
}
/** Something went wrong in the middle. */
function breakMedia(e, code, why) {
  if (isFar(e)) { e.say('break', code, why); return; }
  const s = media(e);
  if (s.error) return;
  s.stop?.(); s.stop = null;
  s.error = new MediaError(SECRET, code, why);
  setTimeout(() => holdLoad(s, false));
  s.network = IDLE;
  N.mediaControl(s.id, 'play', 0);
  tell(e, 'error');
  settlePlay(s, error('AbortError', 'The play() request was interrupted by an error.'));
}

/** Gives bytes to the player. Returns whether that worked, and the new offset. */
function feedMedia(e, source, bytes, offset, from, to, sequence) {
  const s = media(e);
  const [ok, moved, duration, width, height, sound, picture, playable] = N.mediaPush(s.id, source, bytes, offset, from, to, sequence);
  if (!isFar(e)) tellSecrets(e, s);
  if (duration === undefined) return [ok, moved];
  if (!playable) return [false, moved];
  if (isFar(e)) return [ok, moved, { duration, width, height }, () => e.say('has', duration, width, height, sound, picture)];
  s.sound ||= sound; s.picture ||= picture;
  const use = () => nowHas(e, duration, width, height, picture);
  // For files, what they say of themselves counts at once.
  if (source === 0) use();
  return [ok, moved, { duration, width, height }, use];
}
/** An element knows what its media is like. */
function nowHas(e, duration, width, height, picture) {
    const s = media(e);
    // Later on, the pictures tell when they have another size.
    const resized = picture && s.ready === 0;
    if (resized) { s.width = width; s.height = height; }
    if (s.duration !== s.duration) setDuration(e, duration === duration ? duration : Infinity);
    if (s.ready === 0) {
      s.ready = 1;
      captureTracks(e);
      if (resized) tell(e, 'resize');
      tell(e, 'loadedmetadata');
      const [from, until] = fragmentTimes(s.src);
      s.until = until;
      if (s.start > 0 || from > 0) { const t = s.start > 0 ? s.start : from; s.start = 0; seekMedia(e, t); }
    }
}
/** Which part an address asks for, as in `#t=10,20` (Media Fragments). */
function fragmentTimes(url) {
  const at = url.indexOf('#');
  let part = null;
  const decode = (v) => { try { return decodeURIComponent(v); } catch { return v; } };
  if (at >= 0) for (const p of url.slice(at + 1).split('&')) { const k = p.indexOf('='); if (k > 0 && decode(p.slice(0, k)) === 't') part = decode(p.slice(k + 1)); }
  const time = (v) => {
    const m = /^(?:(?:(\d+):)?([0-5]\d):([0-5]\d(?:\.\d*)?)|(\d+(?:\.\d*)?)s?)$/.exec(v);
    return !m ? NaN : m[4] !== undefined ? Number(m[4]) : Number(m[1] ?? 0) * 3600 + Number(m[2]) * 60 + Number(m[3]);
  };
  const m = part === null ? null : /^(?:npt:)?([^,]*)(?:,(.+))?$/.exec(part);
  if (!m) return [0, Infinity];
  const from = m[1] === '' && m[2] !== undefined ? 0 : time(m[1]), to = m[2] === undefined ? Infinity : time(m[2]);
  return from < to ? [from, to] : [0, Infinity];
}
/** Brings the controls up to date. */
function showControls(e) {
  const s = media(e), shown = N.attribute(e, 'controls') !== null;
  if (!shown && !s.controls) return;
  s.controls = shown;
  const l = s.id ? N.mediaBuffered(s.id) : [], d = s.duration > 0 && s.duration < Infinity ? s.duration : 0;
  N.mediaControls(e, shown, !s.paused, e.muted, d ? now(s) / d : 0, d && l.length ? l[l.length - 1] / d : 0);
}
register('mediaClick', (e, x, y, height) => {
  const s = media(e), r = e.getBoundingClientRect(), h = Math.min(height, r.height);
  if (y < r.bottom - h && isVideo(e) || x < r.left + h) { if (s.paused) e.play().catch(() => {}); else e.pause(); }
  else if (x > r.right - h) e.muted = !e.muted;
  else if (s.duration > 0 && s.duration < Infinity) e.currentTime = (x - r.left - h) / (r.width - 2 * h) * s.duration;
  showControls(e);
});
function setDuration(e, d) {
  if (isFar(e)) { e.say('duration', d); return; }
  const s = media(e);
  if (Object.is(s.duration, d)) return;
  s.duration = d;
  tell(e, 'durationchange');
  if (now(s) > d) seekMedia(e, d);
}

/** Looks what can be shown by now, and tells about changes. */
function updateMedia(e) {
  if (isFar(e)) { e.say('update'); return; }
  const s = media(e);
  if (s.live) { updateLive(e); return; }
  showControls(e);
  if (!s.id || s.ready === 0 || s.error) return;
  const [time, running, failed, frames, , , , blocked] = N.mediaState(s.id);
  if (failed) { breakMedia(e, 3, 'The file could not be decoded.'); return; }
  marchOn(e, false);
  const l = N.mediaBuffered(s.id);
  const t = s.seeking ? s.target : time;
  const last = s.duration - Math.min(0.05, s.duration / 2);
  const over = t >= last && (s.complete || s.source !== null && sourceState(s.source).state === 'ended');
  let end = -1;
  for (let i = 0; i < l.length; i += 2) if (t >= l[i] - 0.1 && t < l[i + 1]) end = l[i + 1];
  if (s.complete || s.source !== null && sourceState(s.source).state === 'ended') {
    // Everything there is has come, even if one stream is shorter.
    const all = l.length ? l[l.length - 1] : 0;
    if (end === all) end = s.duration;
  }
  let ready = over ? 2 : end < 0 ? 1 : end >= last || end - t > 3 ? 4 : end - t > 0.15 ? 3 : 2;
  // Without a key it does not go on, whatever is there.
  const lacks = blocked <= t + 0.03;
  if (lacks) ready = Math.min(ready, 2);
  if (blocked === Infinity) s.lacks = false;
  // There has to be a picture before it can be said to be there.
  if (s.picture && frames === 0 && ready > 1) ready = 1;
  if (s.seeking) {
    if (ready === 1 || s.picture && frames === s.seekFrame && !over) ready = 1;
    else {
      s.seeking = false;
      s.from = s.target;
      marchOn(e, true);
      tell(e, 'timeupdate'); tell(e, 'seeked');
    }
  }
  const old = s.ready;
  s.ready = ready;
  if (lacks && !s.lacks) { s.lacks = true; tell(e, 'waitingforkey'); }
  if (ready >= 2 && !s.begun) { s.begun = true; tell(e, 'loadeddata'); setTimeout(() => holdLoad(s, false)); }
  if (ready >= 3 && old < 3) {
    tell(e, 'canplay');
    if (!s.paused) tellPlaying(e);
  }
  if (ready === 4 && old < 4) {
    tell(e, 'canplaythrough');
    if (s.autoplaying && s.paused && e.autoplay && e.isConnected) { s.paused = false; tell(e, 'play'); tellPlaying(e); }
  }
  if (old >= 3 && ready < 3 && !s.paused && !over && (!s.seeking || end < 0)) { if (!s.seeking) tell(e, 'timeupdate'); tell(e, 'waiting'); }
  if (!s.paused && !s.seeking && time >= s.until) { s.until = Infinity; e.pause(); }
  const go = !s.paused && !s.seeking && !(over && time >= last);
  if (go && s.shown !== s.id) { showMedia(e); marchOn(e, false); }
  N.mediaControl(s.id, 'play', go ? 1 : 0);
  if (!s.paused && !s.seeking) s.played = addRange(s.played, Math.min(s.from, time), Math.max(s.from, time));
  s.from = time;
  if (N.now() - s.told > 240 && (running || s.told === 0) && !s.paused) { s.told = N.now(); tell(e, 'timeupdate'); }
  if (over && !s.seeking && !s.paused && !s.ended && (!running || time >= s.duration)) finishMedia(e);
  clearTimeout(s.timer);
  if (!s.paused && !s.ended || s.seeking || !s.begun && l.length) {
    const left = s.duration - time;
    const cue = s.paused || s.seeking ? 100 : Math.max(1, untilCue(e, time) * 1000 / (s.rate || 1) + 1);
    s.timer = setTimeout(() => updateMedia(e), left > 0 ? Math.min(100, cue, Math.max(10, left * 1000)) : 100);
  }
}
/** Tells of initialization data that a file has. Pages do not learn what is in
 * files that they may not read. */
function tellSecrets(e, s) {
  const l = N.mediaSecrets(s.id), turn = s.turn;
  for (let i = 0; i < l.length; i += 2) setTimeout(() => { if (s.turn === turn) keysPart().encrypted(e, s.unread ? '' : l[i], s.unread ? null : l[i + 1]); });
}
const tellPlaying = (e) => {
  const s = media(e);
  tell(e, 'playing');
  setTimeout(() => settlePlay(s));
};
/** A poster is only shown until something plays. */
const showMedia = (e) => { const s = media(e); if (s.id && !s.shown) { s.shown = s.id; N.mediaControl(s.id, 'hidden', 0); } };
function finishMedia(e) {
  const s = media(e), turn = s.turn;
  if (e.loop) { seekMedia(e, 0); return; }
  s.ended = true;
  if (s.captured) captureEnd(e);
  marchOn(e, false);
  setTimeout(() => {
    setTimeout(() => showControls(e));
    if (s.turn !== turn || !s.ended) return;
    N.fire(e, 'timeupdate');
    if (!s.paused) { s.paused = true; N.fire(e, 'pause'); settlePlay(s, error('AbortError', 'The play() request was interrupted by a call to pause().')); }
    N.fire(e, 'ended');
  });
}
function seekMedia(e, t) {
  const s = media(e);
  if (s.live || isStream(s.object)) return;
  if (s.ready === 0) { s.start = t; return; }
  t = Math.max(0, Math.min(t, s.duration === s.duration ? s.duration : t));
  s.seeking = true; s.ended = false;
  s.target = t;
  s.seekFrame = N.mediaState(s.id)[3];
  N.mediaControl(s.id, 'play', 0);
  N.mediaControl(s.id, 'seek', t);
  showMedia(e);
  tell(e, 'seeking');
  clearTimeout(s.timer);
  s.timer = setTimeout(() => updateMedia(e), 5);
}
register('mediaNews', (id) => {
  const e = playing.get(id);
  if (!e) return;
  const s = media(e), [, , , , , width, height] = N.mediaState(id);
  if (s.ready > 0 && width > 0 && (width !== s.width || height !== s.height)) { s.width = width; s.height = height; tell(e, 'resize'); }
  const state = N.mediaState(id);
  if (s.seeking || s.ready < 2 || state[2] || state[7] < Infinity) updateMedia(e);
  if (s.captured) captureFrame(e);
  if (s.frames.length) {
    const time = N.now(), [t, , , shown] = N.mediaState(id);
    for (const [, f] of s.frames.splice(0)) call(f, undefined, time, { presentationTime: time, expectedDisplayTime: time, width: s.width, height: s.height, mediaTime: t, presentedFrames: shown });
  }
});
/** The document goes. */
register('endFloat', () => partsRun[15]?.end());
/** An attribute that says what to play has changed, or a `source` has come. */
register('mediaChanged', (e, why) => {
  if (why === 'tracks' || !isMedia(e)) { trackChanged(e, why); return; }
  const s = media(e);
  if (why === 'float') { partsRun[15]?.stop(e); return; }
  if (why !== 'source') { showCues(e); showPlaying(e, s); }
  if (why === 'src') { if (N.attribute(e, 'src') !== null) { s.object = null; loadMedia(e); } }
  else if (why === 'loading') s.wake?.();
  else if (why === 'new') { if (s.wake) N.defers(e); else if (s.network !== EMPTY || s.turn !== 0) updateMedia(e); else if (N.attribute(e, 'src') !== null || [...e.children].some((c) => c instanceof cls('HTMLSourceElement'))) chooseMedia(e); }
  else if (why === 'source') {
    if (N.attribute(e, 'src') === null && s.object === null && s.network === EMPTY) chooseMedia(e);
    else if (s.last && s.network === NO_SOURCE) { s.last = false; queueMicrotask(s.next); }
  } else if (why === 'gone') {
    queueMicrotask(() => { if (!e.isConnected && partsRun[15]?.video !== e) e.pause(); });
    showControls(e);
  } else updateMedia(e);
});

constants(cls('HTMLMediaElement'), { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3, HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 });
const finiteNumber = (v, name) => { v = Number(v); if (!Number.isFinite(v)) throw new TypeError(`Failed to set the '${name}' property on 'HTMLMediaElement': The provided double value is non-finite.`); return v; };
fill(cls('HTMLMediaElement'), {
  play() {
    if (N.nodeKind(this) !== 1) return Promise.reject(new TypeError('Illegal invocation'));
    const s = media(this);
    if (s.error?.code === 4) return Promise.reject(error('NotSupportedError', 'The element has no supported sources.'));
    const w = Promise.withResolvers();
    s.waiting.push(w);
    if (s.network === EMPTY) chooseMedia(this);
    s.wake?.();
    if (s.ended && !s.live) { s.ended = false; seekMedia(this, 0); captureTracks(this); }
    if (s.paused) {
      s.paused = false;
      s.from = now(s); s.told = 0;
      tell(this, 'play');
      if (s.ready <= 2) tell(this, 'waiting'); else tellPlaying(this);
    } else if (s.ready >= 3) setTimeout(() => settlePlay(s));
    s.autoplaying = false;
    s.begin?.();
    updateMedia(this);
    return w.promise;
  },
  pause() {
    const s = media(this);
    if (s.network === EMPTY) chooseMedia(this);
    s.autoplaying = false;
    if (s.paused) return;
    s.paused = true;
    if (s.id) N.mediaControl(s.id, 'play', 0);
    tell(this, 'timeupdate'); tell(this, 'pause');
    if (s.live) updateLive(this); else showControls(this);
    const list = { waiting: s.waiting.splice(0) };
    setTimeout(() => settlePlay(list, error('AbortError', 'The play() request was interrupted by a call to pause().')));
  },
  load() { loadMedia(this); },
  canPlayType(type) { need(arguments, 1, 'canPlayType', 'HTMLMediaElement'); return ['', 'maybe', 'probably'][N.canPlay(`${type}`, false)]; },
  fastSeek(t) { this.currentTime = t; },
  get paused() { return media(this).paused; }, get ended() { return media(this).ended; }, get seeking() { return media(this).seeking; },
  get duration() { return media(this).duration; },
  get currentTime() { return now(media(this)); },
  set currentTime(v) { seekMedia(this, finiteNumber(v, 'currentTime')); },
  get readyState() { return media(this).ready; }, get networkState() { return media(this).network; },
  get currentSrc() { return media(this).src; }, get error() { return media(this).error; },
  get buffered() { const s = media(this); return new TimeRanges(SECRET, s.id ? N.mediaBuffered(s.id) : []); },
  get seekable() {
    const s = media(this);
    if (s.live || s.ready === 0 && s.duration !== Infinity) return new TimeRanges(SECRET);
    if (s.duration !== Infinity) return new TimeRanges(SECRET, s.duration > 0 ? [0, s.duration] : []);
    const l = N.mediaBuffered(s.id), live = s.source && sourceState(s.source).live;
    if (live) return new TimeRanges(SECRET, l.length ? [Math.min(live[0], l[0]), Math.max(live[1], l[l.length - 1])] : [...live]);
    return new TimeRanges(SECRET, l.length ? [0, l[l.length - 1]] : []);
  },
  get played() { const s = media(this); return new TimeRanges(SECRET, s.live ? liveTime(s.live) > 0 ? [0, liveTime(s.live)] : [] : s.played); },
  get volume() { return media(this).volume; },
  set volume(v) {
    v = finiteNumber(v, 'volume');
    if (!(v >= 0 && v <= 1)) throw error('IndexSizeError', `Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (${v}) is outside the range [0, 1].`);
    if (media(this).volume === v) return;
    media(this).volume = v; toVolume(this);
  },
  get muted() { return media(this).muted ?? this.defaultMuted ?? false; }, set muted(v) { const old = this.muted; media(this).muted = !!v; if (old !== !!v) toVolume(this); },
  get playbackRate() { const s = media(this); return isStream(s.object) ? 1 : s.rate; },
  set playbackRate(v) {
    const s = media(this);
    v = finiteNumber(v, 'playbackRate');
    if (isStream(s.object)) return;
    if (v < 0 || v > 0 && v < 0.0625 || v > 16) throw error('NotSupportedError', `Failed to set the 'playbackRate' property on 'HTMLMediaElement': The provided playback rate (${v}) is not in the supported playback range.`);
    if (s.rate === v) return;
    s.rate = v;
    if (s.id) N.mediaControl(s.id, 'rate', v);
    tell(this, 'ratechange');
  },
  get defaultPlaybackRate() { const s = media(this); return isStream(s.object) ? 1 : s.defaultRate; }, set defaultPlaybackRate(v) { v = finiteNumber(v, 'defaultPlaybackRate'); if (isStream(media(this).object) || media(this).defaultRate === v) return; media(this).defaultRate = v; tell(this, 'ratechange'); },
  get preservesPitch() { return media(this).pitch; }, set preservesPitch(v) { media(this).pitch = !!v; },
  get srcObject() { return media(this).object; },
  set srcObject(v) {
    if (v !== null && v !== undefined && !isStream(v) && !(v instanceof MediaSource) && !(v instanceof Blob) && !sourceHandles.has(v)) throw new TypeError("Failed to set the 'srcObject' property on 'HTMLMediaElement': Failed to convert value to 'MediaStream'.");
    const s = media(this), over = isStream(s.object) && !isStream(v) && s.rate !== s.defaultRate;
    s.object = v ?? null;
    if (sourceHandles.has(v)) sourceHandles.get(v).used = true;
    loadMedia(this);
    if (over) tell(this, 'ratechange');
  },
  setSinkId() { return Promise.resolve(); }, get sinkId() { return ''; },
});
const preload = Object.getOwnPropertyDescriptor(cls('HTMLMediaElement').prototype, 'preload');
// Nothing of a stream can be loaded ahead.
extend(cls('HTMLMediaElement').prototype, { get preload() { return isStream(media(this).object) ? 'none' : call(preload.get, this); }, set preload(v) { call(preload.set, this, v); } });
N.handlers(cls('HTMLMediaElement').prototype, ['encrypted', 'waitingforkey']);
if (global.isSecureContext) extend(cls('HTMLMediaElement').prototype, {
  get mediaKeys() { if (!isMedia(this)) throw new TypeError('Illegal invocation'); return partsRun[16]?.keysOf(this) ?? null; },
  async setMediaKeys(mediaKeys) { if (!isMedia(this)) throw new TypeError('Illegal invocation'); need(arguments, 1, 'setMediaKeys', 'HTMLMediaElement'); return keysPart().set(this, mediaKeys ?? null); },
});
N.handlers(cls('HTMLVideoElement').prototype, ['enterpictureinpicture', 'leavepictureinpicture']);
let frameId = 0;
fill(cls('HTMLVideoElement'), {
  get videoWidth() { return media(this).ready ? media(this).width : 0; }, get videoHeight() { return media(this).ready ? media(this).height : 0; },
  get webkitDecodedFrameCount() { return this.getVideoPlaybackQuality().totalVideoFrames; }, get webkitDroppedFrameCount() { return this.getVideoPlaybackQuality().droppedVideoFrames; },
  getVideoPlaybackQuality() { const s = media(this), [, , , a, b] = s.live ? [0, 0, 0, s.live.shown, 0] : s.id ? N.mediaState(s.id) : [0, 0, 0, 0, 0]; return devicePart().quality({ creationTime: N.now(), droppedVideoFrames: b, totalVideoFrames: a + b, corruptedVideoFrames: 0 }); },
  requestVideoFrameCallback(f) {
    if (!callable(f)) throw new TypeError("Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': parameter 1 is not of type 'Function'.");
    media(this).frames.push([++frameId, f]); return frameId;
  },
  cancelVideoFrameCallback(id) { const s = media(this); s.frames = s.frames.filter((f) => f[0] !== id); },
  async requestPictureInPicture() { if (!isVideo(this)) throw new TypeError('Illegal invocation'); return floatPart().request(this); },
});

// ---- media sources (Media Source Extensions) -----------------------------

const sourceUrls = new Map(), sourceStates = new WeakMap();
/** An element in another thread, for a source in a worker. The player is the
 * same, and the element is told the rest. */
class Far { constructor(id, say) { this.say = say; mediaState.set(this, { id, ready: 1, error: null, duration: NaN, seeking: false, live: null, start: 0 }); } }
const isFar = (e) => e instanceof Far, tellFar = (s, ...what) => { if (isFar(s.element)) s.element.say(...what); };
const sourceState = (m) => sourceStates.get(m);
let sourceId = 0;
class SourceBufferList extends EventTarget {
  #l;
  constructor(key = 0, list) { secret(key); super(); this.#l = list; showItems(this, list); }
  get length() { return this.#l.length; }
}
hide(SourceBufferList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
/** Tells a list that something came or went. */
const listChanged = (o, list, type) => { showItems(o, list); later(o, type); };
N.handlers(SourceBufferList.prototype, ['addsourcebuffer', 'removesourcebuffer']);
expose('SourceBufferList', SourceBufferList);
const later = (o, type) => setTimeout(() => N.fire(o, type));

/** Whether a buffer takes a type. Unlike for `isTypeSupported`, the codecs may
    be left out where the data tell. */
const canBuffer = (type) => N.canPlay(type, true) || /^\s*(audio|video)\/(webm|mp4)\s*$/i.test(type) && N.canPlay(type, false);
class MediaSource extends EventTarget {
  constructor() {
    super();
    const all = [], active = [];
    sourceStates.set(this, { state: 'closed', element: null, all, active, list: new SourceBufferList(SECRET, all), activeList: new SourceBufferList(SECRET, active), duration: NaN, live: null });
  }
  static isTypeSupported(type) { need(arguments, 1, 'isTypeSupported', 'MediaSource'); return `${type}` !== '' && N.canPlay(`${type}`, true) > 0; }
  static get canConstructInDedicatedWorker() { return true; }
  get readyState() { return sourceState(this).state; }
  get sourceBuffers() { return sourceState(this).list; }
  get activeSourceBuffers() { return sourceState(this).activeList; }
  get duration() { const s = sourceState(this); return s.state === 'closed' ? NaN : s.duration; }
  set duration(v) {
    v = Number(v);
    const s = sourceState(this);
    if (!(v >= 0)) throw new TypeError("Failed to set the 'duration' property on 'MediaSource': The provided value is not valid.");
    openedSource(this, 'duration');
    if (s.all.some((b) => b.updating)) throw error('InvalidStateError', "Failed to set the 'duration' property on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.");
    const end = Math.max(0, ...s.all.map((b) => { const l = N.mediaBuffered(media(s.element).id, bufferState(b).id); return l.length ? l[l.length - 1] : 0; }));
    if (v < Math.max(0, ...s.all.map((b) => N.mediaLast(media(s.element).id, bufferState(b).id)))) throw error('InvalidStateError', "Failed to set the 'duration' property on 'MediaSource': Setting duration below highest presentation timestamp of any buffered coded frames is disallowed. Instead, first do asynchronous remove(newDuration, oldDuration) on all sourceBuffers, where newDuration < oldDuration.");
    v = Math.max(v, end);
    if (v === s.duration) return;
    s.duration = v;
    setDuration(s.element, v);
  }
  addSourceBuffer(type) {
    need(arguments, 1, 'addSourceBuffer', 'MediaSource');
    if (!sourceState(this)) throw new TypeError('Illegal invocation');
    type = `${type}`;
    if (type === '') throw new TypeError("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided is empty.");
    if (!canBuffer(type)) throw error('NotSupportedError', `Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('${type}') is unsupported.`);
    const s = openedSource(this, 'addSourceBuffer');
    const b = new SourceBuffer(SECRET, this, type);
    s.all.push(b);
    listChanged(s.list, s.all, 'addsourcebuffer');
    return b;
  }
  removeSourceBuffer(b) {
    need(arguments, 1, 'removeSourceBuffer', 'MediaSource');
    if (!sourceState(this)) throw new TypeError('Illegal invocation');
    if (!(b instanceof SourceBuffer)) throw new TypeError("Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.");
    const s = sourceState(this), i = s.all.indexOf(b);
    if (i < 0) throw error('NotFoundError', "Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.");
    stopAppend(b);
    s.all.splice(i, 1);
    const k = s.active.indexOf(b);
    if (k >= 0) { s.active.splice(k, 1); listChanged(s.activeList, s.active, 'removesourcebuffer'); }
    bufferState(b).source = null;
    if (s.element) N.mediaRemove(media(s.element).id, bufferState(b).id, 0, NaN);
    listChanged(s.list, s.all, 'removesourcebuffer');
  }
  endOfStream(why = undefined) {
    const s = openedSource(this, 'endOfStream');
    if (why !== undefined && why !== 'network' && why !== 'decode') throw new TypeError(`Failed to execute 'endOfStream' on 'MediaSource': The provided value '${why}' is not a valid enum value of type EndOfStreamError.`);
    if (s.all.some((b) => b.updating)) throw error('InvalidStateError', "Failed to execute 'endOfStream' on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.");
    endSource(this, why);
  }
  setLiveSeekableRange(a, b) { need(arguments, 2, 'setLiveSeekableRange', 'MediaSource'); a = Number(a); b = Number(b); const s = openedSource(this, 'setLiveSeekableRange'); if (a < 0 || a > b) throw new TypeError('The range is not valid.'); s.live = [a, b]; tellFar(s, 'live', s.live); }
  clearLiveSeekableRange() { const s = openedSource(this, 'clearLiveSeekableRange'); s.live = null; tellFar(s, 'live', null); }
}
function openedSource(m, name) {
  const s = sourceState(m);
  if (!s) throw new TypeError('Illegal invocation');
  if (s.state !== 'open') throw error('InvalidStateError', `Failed to execute '${name}' on 'MediaSource': The MediaSource's readyState is not 'open'.`);
  return s;
}
N.handlers(MediaSource.prototype, ['sourceopen', 'sourceended', 'sourceclose']);
expose('MediaSource', MediaSource, { alias: ['WebKitMediaSource'] });
function openSource(m, e) {
  const s = sourceState(m);
  Object.assign(s, { state: 'open', element: e, duration: NaN });
  later(m, 'sourceopen');
}
function closeSource(m) {
  const s = sourceState(m);
  if (s.leave) { s.leave(); return; }
  if (isFar(s.element)) N.mediaDrop(media(s.element).id);
  for (const b of s.all) { stopAppend(b); bufferState(b).source = null; }
  Object.assign(s, { state: 'closed', element: null, duration: NaN });
  for (const [o, l] of [[s.activeList, s.active], [s.list, s.all]]) if (l.length) { l.length = 0; listChanged(o, l, 'removesourcebuffer'); }
  later(m, 'sourceclose');
}
function endSource(m, why) {
  const s = sourceState(m), e = s.element, state = media(e);
  s.state = 'ended';
  tellFar(s, 'state', 'ended');
  later(m, 'sourceended');
  if (why === undefined) {
    const end = Math.max(0, ...s.all.map((b) => N.mediaEnd(state.id, bufferState(b).id)));
    s.duration = end;
    N.mediaControl(state.id, 'complete', 1);
    setDuration(e, end);
    updateMedia(e);
  } else if (isFar(e)) e.say('fail', why);
  else failSource(m, e, why);
}
/** A media source says that there is something wrong. */
function failSource(m, e, why) {
  const state = media(e);
  if (state.ready === 0) {
    closeSource(m); dropPlayer(state);
    state.error = new MediaError(SECRET, 4); state.network = NO_SOURCE; tell(e, 'error');
    settlePlay(state, error('NotSupportedError', 'Failed to load because no supported source was found.'));
  } else breakMedia(e, why === 'network' ? 2 : 3, 'The media source has ended with an error.');
}

/** What stands for the source of a worker elsewhere: the end of a pair of ports. */
const sourceHandles = new WeakMap();
class MediaSourceHandle { constructor(key = 0, port) { secret(key); sourceHandles.set(this, { port, gone: false, used: false, loaded: false }); } }
expose('MediaSourceHandle', MediaSourceHandle);
moves('MediaSourceHandle', (o) => sourceHandles.has(o), (o) => { const h = sourceHandles.get(o); return h.gone || h.used; },
  (o, put) => { const h = sourceHandles.get(o); h.gone = true; N.portGive(h.port); put.raw(h.port); },
  (raw) => { const port = raw(); N.portTake(port); if (!has(global, 'MediaSourceHandle')) throw error('DataCloneError', 'A MediaSourceHandle cannot be used here.'); return new MediaSourceHandle(SECRET, port); });
/** The handle of a source in a worker, which waits for an element. */
function handleFor(m) {
  const s = sourceState(m);
  if (!s) throw new TypeError('Illegal invocation');
  if (s.handle) return s.handle;
  const [a, b] = N.ports();
  const port = portTalk(a, (kind, value) => {
    if (kind === 'open') {
      const id = N.mediaJoin(value);
      if (id !== null) openSource(m, new Far(id, (...what) => port.tell('news', what)));
    } else if (kind === 'close' && isFar(s.element)) closeSource(m);
  });
  return s.handle = new MediaSourceHandle(SECRET, b);
}
/** An element begins with the source of a worker. */
function joinSource(m, e) {
  const h = sourceHandles.get(m), state = media(e), turn = state.turn;
  h.loaded = true;
  const s = { state: 'open', element: e, live: null, leave() { sourceStates.set(m, { ...s, state: 'closed', leave() {} }); port.tell('close'); port.close(); } };
  sourceStates.set(m, s);
  const port = portTalk(h.port, (kind, value) => {
    if (kind !== 'news' || state.turn !== turn || !state.id) return;
    const [what, ...r] = value;
    if (what === 'duration') setDuration(e, r[0]);
    else if (what === 'update') { tellSecrets(e, state); updateMedia(e); }
    else if (what === 'has') { state.sound ||= r[3]; state.picture ||= r[4]; nowHas(e, r[0], r[1], r[2], r[4]); }
    else if (what === 'break') breakMedia(e, ...r);
    else if (what === 'fail') failSource(m, e, r[0]);
    else if (what === 'state' || what === 'live') s[what] = r[0];
  });
  port.tell('open', N.mediaShare(state.id));
}

const bufferStates = new WeakMap(), bufferState = (b) => bufferStates.get(b);
/** Above this many bytes, what has been played makes room. */
const ROOM = { video: 150 << 20, audio: 12 << 20 };
class SourceBuffer extends EventTarget {
  constructor(key, source, type) {
    secret(key); super();
    bufferStates.set(this, { id: ++sourceId, source, type, mode: /^audio\/(mpeg|aac)/i.test(type) ? 'sequence' : 'segments', updating: 0, offset: 0, from: 0, to: Infinity, timer: 0, started: false });
  }
  get mode() { return bufferState(this).mode; }
  set mode(v) { if (v !== 'segments' && v !== 'sequence') return; const s = needIdle(this, 'mode'); if (v === 'segments' && /^audio\/(mpeg|aac)/i.test(s.type)) throw new TypeError('The mode of this buffer cannot be changed.'); reopen(this); needWhole(this, 'mode'); s.mode = v; if (v === 'sequence') N.mediaPlace(playerOf(this), s.id); }
  get updating() { return bufferState(this).updating !== 0; }
  get buffered() {
    const s = bufferState(this);
    if (!s.source) throw error('InvalidStateError', "Failed to read the 'buffered' property from 'SourceBuffer': This SourceBuffer has been removed from the parent media source.");
    return new TimeRanges(SECRET, N.mediaBuffered(media(sourceState(s.source).element).id, s.id));
  }
  get timestampOffset() { return bufferState(this).offset; }
  set timestampOffset(v) { v = finiteNumber(v, 'timestampOffset'); const s = needIdle(this, 'timestampOffset'); reopen(this); needWhole(this, 'timestampOffset'); s.offset = v; if (s.mode === 'sequence') N.mediaPlace(playerOf(this), s.id, v); }
  get appendWindowStart() { return bufferState(this).from; }
  set appendWindowStart(v) { v = finiteNumber(v, 'appendWindowStart'); const s = needIdle(this, 'appendWindowStart'); if (v < 0 || v >= s.to) throw new TypeError("Failed to set the 'appendWindowStart' property on 'SourceBuffer': The value is out of range."); s.from = v; }
  get appendWindowEnd() { return bufferState(this).to; }
  set appendWindowEnd(v) { v = Number(v); const s = needIdle(this, 'appendWindowEnd'); if (!(v > s.from)) throw new TypeError("Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value is out of range."); s.to = v; }
  appendBuffer(data) {
    need(arguments, 1, 'appendBuffer', 'SourceBuffer');
    if (!(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data) || Object.prototype.toString.call(data.buffer) === '[object SharedArrayBuffer]') throw new TypeError("Failed to execute 'appendBuffer' on 'SourceBuffer': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
    const s = needIdle(this, 'appendBuffer');
    const e = sourceState(s.source).element, id = media(e).id;
    if (media(e).error) throw error('InvalidStateError', "Failed to execute 'appendBuffer' on 'SourceBuffer': The HTMLMediaElement.error attribute is not null.");
    reopen(this);
    const bytes = data.byteLength ? new Uint8Array(viewBytes(data)) : new Uint8Array(0);
    const room = /^audio/i.test(s.type) ? ROOM.audio : ROOM.video;
    if (N.mediaBytes(id, s.id) + bytes.length > room) {
      N.mediaRemove(id, s.id, 0, Math.max(0, now(media(e)) - 10));
      if (N.mediaBytes(id, s.id) + bytes.length > room) throw error('QuotaExceededError', "Failed to execute 'appendBuffer' on 'SourceBuffer': The SourceBuffer is full, and cannot free space to append additional buffers.");
    }
    run(this, () => {
      const [ok, offset, info, use] = feedMedia(e, s.id, bytes, s.offset, s.from, s.to, s.mode === 'sequence');
      if (s.mode === 'sequence') s.offset = offset;
      if (info) {
        const all = sourceState(s.source);
        s.started = true;
        if (!all.active.includes(this)) {
          all.active.push(this);
          all.active.sort((a, b) => all.all.indexOf(a) - all.all.indexOf(b));
          listChanged(all.activeList, all.active, 'addsourcebuffer');
        }
        if (all.duration !== all.duration) { all.duration = info.duration === info.duration ? info.duration : Infinity; setDuration(e, all.duration); }
        // The element has metadata once every buffer has it.
        s.use = use;
        if (all.all.every((b) => bufferState(b).started)) for (const b of all.all) { const u = bufferState(b).use; bufferState(b).use = null; u?.(); }
      }
      const until = N.mediaEnd(id, s.id), all = sourceState(s.source);
      if (until > all.duration) { all.duration = until; setDuration(e, all.duration); }
      if (ok) updateMedia(e);
      return ok;
    });
  }
  abort() {
    const s = bufferState(this);
    if (!s.source) throw error('InvalidStateError', "Failed to execute 'abort' on 'SourceBuffer': This SourceBuffer has been removed from the parent media source.");
    openedSource(s.source, 'abort');
    if (s.updating === 2) throw error('InvalidStateError', "Failed to execute 'abort' on 'SourceBuffer': Aborting asynchronous remove() operation is disallowed.");
    stopAppend(this);
    N.mediaReset(media(sourceState(s.source).element).id, s.id);
    s.from = 0; s.to = Infinity;
  }
  remove(from, to) {
    need(arguments, 2, 'remove', 'SourceBuffer');
    from = finiteNumber(from, 'start'); to = Number(to);
    const s = needIdle(this, 'remove');
    const all = sourceState(s.source);
    if (all.duration !== all.duration || from < 0 || from > all.duration) throw new TypeError(`Failed to execute 'remove' on 'SourceBuffer': The start provided (${from}) is outside the range (0, ${all.duration}).`);
    if (!(to > from)) throw new TypeError(`Failed to execute 'remove' on 'SourceBuffer': The end value provided (${to}) must be greater than the start value provided (${from}).`);
    reopen(this);
    run(this, () => { N.mediaRemove(media(all.element).id, s.id, from, to); updateMedia(all.element); return true; }, 2);
  }
  changeType(type) {
    need(arguments, 1, 'changeType', 'SourceBuffer');
    type = `${type}`;
    if (type === '') throw new TypeError("Failed to execute 'changeType' on 'SourceBuffer': The type provided is empty.");
    const s = needIdle(this, 'changeType');
    if (!canBuffer(type)) throw error('NotSupportedError', `Failed to execute 'changeType' on 'SourceBuffer': The type provided ('${type}') is unsupported.`);
    reopen(this);
    s.type = type;
    if (/^audio\/(mpeg|aac)/i.test(type)) s.mode = 'sequence';
    N.mediaReset(media(sourceState(s.source).element).id, s.id, true);
  }
}
N.handlers(SourceBuffer.prototype, ['updatestart', 'update', 'updateend', 'error', 'abort']);
expose('SourceBuffer', SourceBuffer);
function needIdle(b, name) {
  const s = bufferState(b);
  if (!s.source) throw error('InvalidStateError', `Failed to execute '${name}' on 'SourceBuffer': This SourceBuffer has been removed from the parent media source.`);
  if (s.updating) throw error('InvalidStateError', `Failed to execute '${name}' on 'SourceBuffer': This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.`);
  return s;
}
const playerOf = (b) => media(sourceState(bufferState(b).source).element).id;
/** Times cannot be moved in the middle of a piece. */
function needWhole(b, name) {
  if (N.mediaWithin(playerOf(b), bufferState(b).id)) throw error('InvalidStateError', `Failed to set the '${name}' property on 'SourceBuffer': The media segment is not complete yet.`);
}
/** Adding something to a source that had ended opens it again. */
function reopen(b) {
  const m = bufferState(b).source, s = sourceState(m);
  if (s.state !== 'ended') return;
  s.state = 'open';
  tellFar(s, 'state', 'open');
  N.mediaControl(media(s.element).id, 'complete', 0);
  later(m, 'sourceopen');
}
/** Does something with a buffer after the script, with the events around it. */
function run(b, f, kind = 1) {
  const s = bufferState(b);
  s.updating = kind;
  later(b, 'updatestart');
  s.timer = setTimeout(() => {
    const ok = f();
    // What the element has to say about it comes first.
    s.timer = setTimeout(() => {
      s.updating = 0;
      if (!ok) N.mediaReset(playerOf(b), s.id);
      N.fire(b, ok ? 'update' : 'error');
      N.fire(b, 'updateend');
      if (!ok && s.source && sourceState(s.source).state === 'open') endSource(s.source, 'decode');
    });
  });
}
function stopAppend(b) {
  const s = bufferState(b);
  if (!s.updating) return;
  clearTimeout(s.timer);
  s.updating = 0;
  later(b, 'abort'); later(b, 'updateend');
}
{
  const make = URL.createObjectURL, drop = URL.revokeObjectURL;
  extend(URL, {
    createObjectURL(o) {
      if (!(o instanceof MediaSource)) return Reflect.apply(make, URL, arguments);
      const url = `blob:${origin()}/${uuid()}`;
      // The page keeps the source, or lets it go along with the address.
      sourceUrls.set(url, { deref: () => o });
      return url;
    },
    revokeObjectURL(url) { sourceUrls.delete(`${url}`); Reflect.apply(drop, URL, arguments); },
  });
}
