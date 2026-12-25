(function (N, global, T) {
'use strict';
// Recording (https://w3c.github.io/mediacapture-record/). This part only runs
// once a page uses it. `T` has what the other parts share.
const { Object, TypeError, Event, setTimeout, clearTimeout, Blob, EventTarget, Map, Set, WeakMap, expose, error, need, dictionary, streamLists, trackOf, watchTrack, watchStream, captureSinks } = T;

class BlobEvent extends Event {
  #d; #t;
  constructor(type, init) {
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'BlobEvent': 2 arguments required, but only ${arguments.length} present.`);
    super(type, init);
    const { data, timecode } = dictionary(init, 'BlobEventInit');
    if (!(data instanceof Blob)) throw new TypeError(`Failed to construct 'BlobEvent': Failed to read the 'data' property from 'BlobEventInit': ${data === undefined ? 'Required member is undefined.' : "Failed to convert value to 'Blob'."}`);
    this.#d = data; this.#t = timecode === undefined ? NaN : +timecode;
  }
  get data() { return this.#d; } get timecode() { return this.#t; }
}

const codecs = { vp8: 'vp8', 'vp8.0': 'vp8', avc1: 'h264', avc3: 'h264', h264: 'h264', opus: 'opus', pcm: 'pcm', mp4a: 'aac' };
const containers = { 'video/webm': 'webm', 'audio/webm': 'webm', 'video/x-matroska': 'mkv', 'audio/x-matroska': 'mkv', 'video/matroska': 'mkv', 'audio/matroska': 'mkv', 'video/mp4': 'mp4', 'audio/mp4': 'mp4' };
/** What a type asks for: the container, whether there is only sound, and the
 * codecs with their names. Nothing if that cannot be done. */
function understand(type) {
  const parts = /^\s*([\w-]+\/[\w-]+)\s*(;.*)?$/s.exec(type);
  if (!parts) return null;
  const name = parts[1].toLowerCase(), container = Object.hasOwn(containers, name) ? containers[name] : null;
  if (!container) return null;
  const out = { container, sound: name.startsWith('audio/'), video: null, audio: null, names: {} };
  const list = /;\s*codecs\s*=\s*("([^"]*)"|[^;]*)/i.exec(parts[2] ?? '');
  for (let c of (list ? list[2] ?? list[1] : '').split(',')) {
    c = c.trim();
    if (!c) continue;
    const l = c.toLowerCase(), base = l === 'vp8.0' ? l : l.split('.')[0], kind = Object.hasOwn(codecs, base) ? codecs[base] : null;
    if (!kind || !N.records(kind)) return null;
    // What VP8 calls a profile does not matter.
    if (base === 'avc1' || base === 'avc3' ? l !== base && !/^avc[13]\.(42|4d|64)[0-9a-f]{4}$/.test(l) : base === 'mp4a' ? l !== 'mp4a.40.2' : base !== 'vp8' && l !== base) return null;
    if (container === 'mp4' ? kind === 'vp8' || kind === 'pcm' || base === 'h264' : kind === 'aac') return null;
    const where = kind === 'vp8' || kind === 'h264' ? 'video' : 'audio';
    if (where === 'video' && out.sound || out[where]) return null;
    out[where] = kind;
    out.names[where] = c;
  }
  return out;
}
const states = new WeakMap(), stateOf = (r) => { const s = states.get(r); if (!s) throw new TypeError('Illegal invocation'); return s; };
const clamp = (v, a, b) => v < a ? a : v > b ? b : v;

class MediaRecorder extends EventTarget {
  constructor(stream, options = undefined) {
    const how = "Failed to construct 'MediaRecorder'";
    if (!arguments.length) throw new TypeError(`${how}: 1 argument required, but only 0 present.`);
    super();
    if (!N.isActive()) throw error('NotSupportedError', `${how}: Execution context is detached.`);
    if (!streamLists.has(stream)) throw new TypeError(`${how}: parameter 1 is not of type 'MediaStream'.`);
    const o = dictionary(options, 'MediaRecorderOptions'), whole = (v) => v === undefined ? undefined : +v >>> 0;
    const mode = o.audioBitrateMode === undefined ? 'variable' : `${o.audioBitrateMode}`;
    if (mode !== 'variable' && mode !== 'constant') throw new TypeError(`${how}: Failed to read the 'audioBitrateMode' property from 'MediaRecorderOptions': The provided value '${mode}' is not a valid enum value of type BitrateMode.`);
    const sound = whole(o.audioBitsPerSecond), both = whole(o.bitsPerSecond), type = o.mimeType === undefined ? '' : `${o.mimeType}`;
    const count = whole(o.videoKeyFrameIntervalCount), time = o.videoKeyFrameIntervalDuration, picture = whole(o.videoBitsPerSecond);
    if (count !== undefined && time !== undefined) throw error('NotSupportedError', `${how}: videoKeyFrameIntervalDuration and videoKeyFrameIntervalCount can't both be specified.`);
    const plan = type ? understand(type) : { container: '', sound: false, video: null, audio: null, names: {} };
    if (!plan) throw error('NotSupportedError', `${how}: Failed to initialize native MediaRecorder the type provided (${type}) is not supported.`);
    let a = sound ?? 128000, v = picture ?? 2500000;
    if (both !== undefined) {
      // The sound gets a tenth of it.
      a = clamp(Math.floor(both / 10), 6000, 128000);
      v = Math.max(both - a, 10000);
    }
    states.set(this, { stream, type, plan, both, audio: a && clamp(a, 6000, 510000), video: v, mode, state: 'inactive', time: +(time ?? 0), count: count ?? 0, id: 0, failure: null });
  }
  get stream() { return stateOf(this).stream; } get mimeType() { return stateOf(this).type; } get state() { return stateOf(this).state; }
  get videoBitsPerSecond() { return stateOf(this).video; } get audioBitsPerSecond() { return stateOf(this).audio; } get audioBitrateMode() { return stateOf(this).mode; }

  start(timeslice = undefined) {
    const s = stateOf(this), how = "Failed to execute 'start' on 'MediaRecorder'";
    if (s.state !== 'inactive') throw error('InvalidStateError', `${how}: The MediaRecorder's state is '${s.state}'.`);
    if (!N.isActive()) throw error('NotSupportedError', `${how}: Execution context is detached.`);
    const slice = timeslice === undefined ? null : Math.max(0, Math.trunc(+timeslice) || 0);
    const live = s.stream.getTracks().filter((t) => t.readyState === 'live'), video = live.find((t) => t.kind === 'video'), sounds = live.filter((t) => t.kind === 'audio');
    const { plan } = s;
    if (!live.length || video && plan.sound) throw error('NotSupportedError', `${how}: The MediaRecorder cannot start because there are no audio or video tracks available.`);
    const container = plan.container || 'webm';
    // All of what both may have goes to the only one.
    if (s.both !== undefined && !(video && sounds.length)) { s.audio = video ? 0 : clamp(s.both, 6000, 510000); s.video = video ? Math.max(s.both, 10000) : 0; }
    const v = video ? plan.video ?? (container === 'mp4' ? 'h264' : 'vp8') : '', a = sounds.length ? plan.audio ?? (container === 'mp4' ? 'aac' : 'opus') : '';
    const id = (v ? N.records(v) : true) && (a ? N.records(a) : true) ? N.recordNew(container, v, a, sounds.map((t) => trackOf(t).source.tap), s.video || 2500000, s.audio || 128000, s.mode === 'constant', s.time / 1000, s.count) : null;
    if (id === null) throw error('UnknownError', `${how}: Failed to start native recording.`);
    const names = [];
    if (v) names.push(plan.names.video && plan.names.video !== 'h264' ? plan.names.video : { h264: 'avc1', vp8: 'vp8' }[v]);
    if (a) names.push(plan.names.audio ?? { aac: 'mp4a.40.2' }[a] ?? a);
    // WebM knows neither H.264 nor plain samples.
    const file = container === 'mp4' ? 'mp4' : container === 'mkv' || v === 'h264' || a === 'pcm' && v ? 'x-matroska' : 'webm';
    Object.assign(s, { state: 'recording', id, slice, began: false, first: null, parts: [], asked: new Set(), number: 0, full: `${v ? 'video' : 'audio'}/${file};codecs=${names}`, off: [], live: new Set(live), ends: false, failure: null, still: 0, cutter: 0 });
    const goes = () => s.id === id && !s.ends;
    captureSinks.set(id, () => this.#news(id));
    sounds.forEach((t, i) => {
      const gate = () => N.recordDo(id, 'gate', i, trackOf(t).enabled && !trackOf(t).muted);
      gate();
      s.off.push(watchTrack(t, (what) => { if (what === 'enabled' || what === 'muted') gate(); }));
    });
    if (video) {
      const t = trackOf(video);
      let seen = -1;
      const show = () => { if (t.source.frames) N.recordDo(id, 'picture', t.source.feed, !t.enabled); };
      s.off.push(watchTrack(video, (what) => { if (what === 'frame' || what === 'enabled') show(); }));
      show();
      // One that stays the same is written again now and then.
      const again = () => { if (!goes()) return; if (t.source.frames === seen) show(); seen = t.source.frames; s.still = setTimeout(again, 1000); };
      s.still = setTimeout(again, 1000);
    }
    for (const t of live) s.off.push(watchTrack(t, (what) => { if (what === 'ended') { s.live.delete(t); if (!s.live.size) setTimeout(() => { if (goes()) this.#end(); }); } }));
    s.off.push(watchStream(s.stream, () => setTimeout(() => {
      if (!goes()) return;
      s.failure = error('InvalidModificationError', 'Tracks in MediaStream were added or removed.');
      this.#end();
    })));
    if (slice !== null) {
      const every = Math.max(slice, container === 'mp4' ? 100 : 20);
      const cut = () => { if (!goes()) return; if (s.state === 'recording') N.recordDo(id, 'flush', 0); s.cutter = setTimeout(cut, every); };
      s.cutter = setTimeout(cut, every);
    }
  }
  /** Something has come from the thread that records. */
  #news(id) {
    const s = stateOf(this), news = N.recordTake(id);
    if (!news || s.id !== id || !N.isActive()) return;
    const [bytes, flushed, end] = news;
    if (bytes.byteLength) { s.parts.push(bytes); this.#begin(); if (s.slice === 0 && s.first === null) this.#give(); }
    for (const n of flushed) if (n === 0 ? s.slice !== null && s.parts.length && !s.ends : s.asked.delete(n)) this.#give();
    if (end === 2) { s.failure ??= error('EncodingError', 'The recording has failed.'); s.state = 'inactive'; }
    if (end) this.#over();
  }
  #begin() {
    const s = stateOf(this);
    if (s.began) return;
    s.began = true;
    s.type = s.full;
    N.fire(this, 'start');
  }
  #give() {
    const s = stateOf(this), parts = s.parts.splice(0), time = N.now();
    s.first ??= time;
    N.fire(this, new BlobEvent('dataavailable', { data: new Blob(parts, { type: s.full }), timecode: time - s.first }));
  }
  /** Ends the recording; the rest of the file is still to come. */
  #end() { const s = stateOf(this); s.state = 'inactive'; this.#leave(); N.recordDo(s.id, 'stop', 0); }
  #leave() { const s = stateOf(this); s.ends = true; clearTimeout(s.still); clearTimeout(s.cutter); s.off.splice(0).forEach((f) => f()); }
  #over() {
    const s = stateOf(this), { failure } = s;
    this.#leave();
    captureSinks.delete(s.id);
    this.#begin();
    s.id = 0;
    if (failure) N.fire(this, new global.ErrorEvent('error', { error: failure, message: failure.message }));
    if (s.id !== 0) return;
    this.#give();
    if (N.isActive()) N.fire(this, 'stop');
  }
  stop() { if (stateOf(this).state !== 'inactive') this.#end(); }
  pause() { this.#hold('pause', 'paused', 1); }
  resume() { this.#hold('resume', 'recording', 0); }
  #hold(name, to, on) {
    const s = stateOf(this);
    if (s.state === 'inactive') throw error('InvalidStateError', `Failed to execute '${name}' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.`);
    if (s.state === to) return;
    s.state = to; N.recordDo(s.id, 'pause', on);
    setTimeout(() => N.fire(this, name));
  }
  requestData() {
    const s = stateOf(this);
    if (s.state === 'inactive') throw error('InvalidStateError', "Failed to execute 'requestData' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.");
    if (!s.began) { setTimeout(() => N.fire(this, new BlobEvent('dataavailable', { data: new Blob([], { type: s.type }), timecode: 0 }))); return; }
    s.asked.add(++s.number);
    N.recordDo(s.id, 'flush', s.number);
  }
  static isTypeSupported(type) { need(arguments, 1, 'isTypeSupported', 'MediaRecorder'); type = `${type}`; return type === '' || understand(type) !== null; }
}
N.handlers(MediaRecorder.prototype, ['start', 'stop', 'dataavailable', 'pause', 'resume', 'error']);
expose('MediaRecorder', MediaRecorder);
expose('BlobEvent', BlobEvent);
})
