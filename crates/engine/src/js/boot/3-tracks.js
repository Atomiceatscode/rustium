// ---- text tracks (HTML "Timed text tracks" and WebVTT) ---------------------

/** What belongs to a track, a cue, a list or a `track` element. */
const trackStates = new WeakMap(), cueStates = new WeakMap(), cueLists = new WeakMap(), trackLists = new WeakMap(), trackElements = new WeakMap();
const stateOf = (map, o) => { const s = map.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
/** Gives an object the items of a list as its own members. */
function showItems(o, list) {
  let n = 0;
  for (; n < list.length; n++) if (o[n] !== list[n]) Object.defineProperty(o, n, { value: list[n], writable: false, enumerable: true, configurable: true });
  // Nothing can be put where there is no item.
  for (; has(o, n) && has(Object.getOwnPropertyDescriptor(o, n), 'value'); n++) Object.defineProperty(o, n, { get() {}, set: undefined, enumerable: false, configurable: true });
  if (!has(o, n)) Object.defineProperty(o, n, { get() {}, set: undefined, enumerable: false, configurable: true });
}
const isMedia = (e) => e instanceof cls('HTMLMediaElement');
const KINDS_OF_TRACKS = ['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'];

class TextTrackCueList {
  constructor(key = 0) { secret(key); }
  get length() { return stateOf(cueLists, this).length; }
  getCueById(id) { need(arguments, 1, 'getCueById', 'TextTrackCueList'); id = `${id}`; return id === '' ? null : stateOf(cueLists, this).find((c) => c.id === id) ?? null; }
}
hide(TextTrackCueList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
expose('TextTrackCueList', TextTrackCueList);
const setCues = (o, list) => { cueLists.set(o, list); showItems(o, list); };

class TextTrack extends EventTarget {
  constructor(key = 0, s) { secret(key); super(); trackStates.set(this, { mode: 'disabled', chosen: false, media: null, element: null, all: [], list: null, active: null, ...s }); }
  get kind() { const s = stateOf(trackStates, this); return s.element ? s.element.kind : s.kind; }
  get label() { const s = stateOf(trackStates, this); return s.element ? s.element.label : s.label; }
  get language() { const s = stateOf(trackStates, this); return s.element ? s.element.srclang : s.language; }
  get id() { const s = stateOf(trackStates, this); return s.element ? s.element.id : ''; }
  get mode() { return stateOf(trackStates, this).mode; }
  set mode(v) { const s = stateOf(trackStates, this); v = `${v}`; if (['disabled', 'hidden', 'showing'].includes(v)) { s.chosen = true; setMode(this, v); } }
  get cues() { const s = stateOf(trackStates, this); if (s.mode === 'disabled') return null; if (!s.list) { s.list = new TextTrackCueList(SECRET); setCues(s.list, s.all); } return s.list; }
  get activeCues() {
    const s = stateOf(trackStates, this);
    if (s.mode === 'disabled') return null;
    s.active ??= new TextTrackCueList(SECRET);
    setCues(s.active, s.all.filter((c) => cueStates.get(c).active));
    return s.active;
  }
  addCue(c) {
    const s = stateOf(trackStates, this);
    need(arguments, 1, 'addCue', 'TextTrack');
    if (!(c instanceof TextTrackCue)) throw new TypeError("Failed to execute 'addCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'.");
    cueStates.get(c).track?.removeCue(c);
    placeCue(this, c);
    cuesChanged(s);
  }
  removeCue(c) {
    const s = stateOf(trackStates, this);
    need(arguments, 1, 'removeCue', 'TextTrack');
    if (!(c instanceof TextTrackCue)) throw new TypeError("Failed to execute 'removeCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'.");
    const i = s.all.indexOf(c);
    if (i < 0) throw error('NotFoundError', "Failed to execute 'removeCue' on 'TextTrack': The specified cue is not listed in the TextTrack's list of cues.");
    s.all.splice(i, 1);
    Object.assign(cueStates.get(c), { track: null, active: false });
    cuesChanged(s);
  }
}
N.handlers(TextTrack.prototype, ['cuechange']);
expose('TextTrack', TextTrack);
/** Puts a cue where it belongs by its times. */
function placeCue(track, c) {
  const { all } = trackStates.get(track), s = cueStates.get(c);
  s.track = track;
  const before = (a, b) => a.start < b.start || a.start === b.start && a.end > b.end;
  let i = all.length;
  while (i > 0 && before(s, cueStates.get(all[i - 1]))) i--;
  all.splice(i, 0, c);
}
function cuesChanged(s) {
  if (s.list) setCues(s.list, s.all);
  if (s.media && s.mode !== 'disabled') { marchOn(s.media, false); showCues(s.media); }
}
function setMode(track, mode) {
  const s = trackStates.get(track);
  if (s.mode === mode) return;
  s.mode = mode;
  if (mode === 'disabled') for (const c of s.all) cueStates.get(c).active = false;
  if (s.element && mode !== 'disabled' && trackElement(s.element).ready === 0) loadTrack(s.element);
  if (s.media) {
    const list = mediaTracks(s.media);
    if (!list.telling) { list.telling = true; setTimeout(() => { list.telling = false; N.fire(list.object, 'change'); }); }
    marchOn(s.media, false);
    showCues(s.media);
  }
}

class TextTrackCue extends EventTarget {
  constructor(key = 0, s) { secret(key); super(); cueStates.set(this, { id: '', track: null, pause: false, active: false, ...s }); }
  get track() { return stateOf(cueStates, this).track; }
  get id() { return stateOf(cueStates, this).id; } set id(v) { stateOf(cueStates, this).id = `${v}`; }
  get startTime() { return stateOf(cueStates, this).start; }
  set startTime(v) { retime(this, 'start', finiteCue(v, 'startTime')); }
  get endTime() { return stateOf(cueStates, this).end; }
  set endTime(v) { v = Number(v); if (v !== Infinity) finiteCue(v, 'endTime'); retime(this, 'end', v); }
  get pauseOnExit() { return stateOf(cueStates, this).pause; } set pauseOnExit(v) { stateOf(cueStates, this).pause = !!v; }
}
N.handlers(TextTrackCue.prototype, ['enter', 'exit']);
expose('TextTrackCue', TextTrackCue);
const finiteCue = (v, name, of = 'TextTrackCue') => { v = Number(v); if (!Number.isFinite(v)) throw new TypeError(`Failed to set the '${name}' property on '${of}': The provided double value is non-finite.`); return v; };
function retime(c, name, v) {
  const s = stateOf(cueStates, c);
  if (Object.is(s[name], v)) return;
  s[name] = v;
  if (!s.track) return;
  const t = trackStates.get(s.track);
  t.all.splice(t.all.indexOf(c), 1);
  placeCue(s.track, c);
  cuesChanged(t);
}
/** A part of the look of a cue. */
const cueLook = (own, name, check) => {
  const p = {
  get() { return stateOf(cueStates, this)[name]; },
  set(v) { const s = stateOf(cueStates, this); v = check(v); if (v === undefined || v === s[name]) return; s[name] = v; if (s.active) showCues(trackStates.get(s.track).media); },
  enumerable: true, configurable: true,
  };
  for (const k of ['get', 'set']) Object.defineProperty(p[k], 'name', { value: `${k} ${own}`, configurable: true });
  return p;
};
const cueWord = (list) => (v) => { v = `${v}`; return list.includes(v) ? v : undefined; };
const cuePercent = (name, auto) => (v) => {
  if (auto && v === 'auto') return v;
  v = finiteCue(v, name, 'VTTCue');
  if (!(v >= 0 && v <= 100)) throw error('IndexSizeError', `Failed to set the '${name}' property on 'VTTCue': The value provided (${v}) is outside the range [0, 100].`);
  return v;
};
class VTTCue extends TextTrackCue {
  constructor(startTime, endTime, text) {
    if (arguments.length < 3) throw new TypeError(`Failed to construct 'VTTCue': 3 arguments required, but only ${arguments.length} present.`);
    startTime = Number(startTime);
    if (!Number.isFinite(startTime)) throw new TypeError("Failed to construct 'VTTCue': The provided double value is non-finite.");
    endTime = Number(endTime);
    if (endTime !== Infinity && !Number.isFinite(endTime)) throw new TypeError("Failed to construct 'VTTCue': The provided double value is non-finite.");
    super(SECRET, { start: startTime, end: endTime, text: `${text}`, vertical: '', snap: true, line: 'auto', position: 'auto', size: 100, align: 'center' });
  }
  getCueAsHTML() { return cueToHtml(readCue(stateOf(cueStates, this).text)); }
}
Object.defineProperties(VTTCue.prototype, {
  vertical: cueLook('vertical', 'vertical', cueWord(['', 'rl', 'lr'])),
  snapToLines: cueLook('snapToLines', 'snap', (v) => !!v),
  line: cueLook('line', 'line', (v) => v === 'auto' ? v : finiteCue(v, 'line', 'VTTCue')),
  position: cueLook('position', 'position', cuePercent('position', true)),
  size: cueLook('size', 'size', cuePercent('size', false)),
  align: cueLook('align', 'align', cueWord(['start', 'center', 'end', 'left', 'right'])),
  text: cueLook('text', 'text', (v) => `${v}`),
});
expose('VTTCue', VTTCue);

class TextTrackList extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  get length() { return listed(this).length; }
  getTrackById(id) { need(arguments, 1, 'getTrackById', 'TextTrackList'); id = `${id}`; return listed(this).find((t) => t.id === id) ?? null; }
}
hide(TextTrackList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
N.handlers(TextTrackList.prototype, ['change', 'addtrack', 'removetrack']);
expose('TextTrackList', TextTrackList);
/** The tracks of a media element: those of its children, then those that scripts have added. */
function mediaTracks(e) {
  let l = trackLists.get(e);
  if (!l) {
    const object = new TextTrackList(SECRET);
    trackLists.set(e, l = { object, media: e, added: [], known: [], telling: false, marched: undefined });
    trackLists.set(object, l);
  }
  return l;
}
function listed(object) {
  const l = stateOf(trackLists, object);
  refreshTracks(l.media);
  return l.known;
}
/** Looks which tracks there are now, and tells about changes. */
function refreshTracks(e) {
  const l = mediaTracks(e), now = [];
  for (let c = e.firstElementChild; c; c = c.nextElementSibling) if (c instanceof cls('HTMLTrackElement')) now.push(trackElement(c).track);
  now.push(...l.added);
  const old = l.known;
  if (now.length === old.length && now.every((t, i) => t === old[i])) return;
  l.known = now;
  showItems(l.object, now);
  const tell = (type, track) => setTimeout(() => N.fire(l.object, new global.TrackEvent(type, { track })));
  for (const t of old) if (!now.includes(t)) {
    trackStates.get(t).media = null;
    tell('removetrack', t);
  }
  let news = false;
  for (const t of now) if (!old.includes(t)) {
    const s = trackStates.get(t);
    s.media = e;
    tell('addtrack', t);
    if (s.element) { news = true; if (s.mode !== 'disabled') loadTrack(s.element); }
  }
  if (news) setTimeout(() => chooseTracks(e));
  marchOn(e, false);
  showCues(e);
}
/** Turns those tracks on that say that they are for everyone. */
function chooseTracks(e) {
  const l = mediaTracks(e).known;
  const wanted = (t) => { const s = trackStates.get(t); return s.element && !s.chosen && s.mode === 'disabled' && s.element.default; };
  for (const kinds of [['subtitles', 'captions'], ['descriptions'], ['chapters']]) {
    const some = l.filter((t) => kinds.includes(t.kind));
    if (some.some((t) => t.mode === 'showing')) continue;
    const t = some.find(wanted);
    if (t) { trackStates.get(t).chosen = true; setMode(t, kinds[0] === 'subtitles' ? 'showing' : 'hidden'); }
  }
  for (const t of l) if (t.kind === 'metadata' && wanted(t)) setMode(t, 'hidden');
}

const trackElement = (e) => {
  let s = trackElements.get(e);
  if (!s) trackElements.set(e, s = { ready: 0, turn: 0, stop: null, track: new TextTrack(SECRET, { element: e }) });
  return s;
};
constants(cls('HTMLTrackElement'), { NONE: 0, LOADING: 1, LOADED: 2, ERROR: 3 });
fill(cls('HTMLTrackElement'), { get readyState() { return trackElement(this).ready; }, get track() { return trackElement(this).track; } });
/** Fetches the file of a `track` element, if anyone wants it. */
function loadTrack(e) {
  const s = trackElement(e), t = trackStates.get(s.track);
  s.stop?.(); s.stop = null;
  const turn = ++s.turn;
  if (t.mode === 'disabled' || !t.media) return;
  setTimeout(() => {
    if (s.turn !== turn || !t.media) return;
    s.ready = 1;
    const over = (cues) => {
      if (s.turn !== turn) return;
      s.stop = null;
      setTimeout(() => {
        if (s.turn !== turn) return;
        s.ready = cues ? 2 : 3;
        if (cues) { t.sheets = cues.sheets; for (const c of cues) placeCue(s.track, c); cuesChanged(t); }
        N.fire(e, cues ? 'load' : 'error');
      });
    };
    const src = N.attribute(e, 'src'), p = src ? N.resolve(src) : null;
    if (!p) { over(null); return; }
    if (s.blob) { s.blob.then((b) => over(b === null ? null : parseVtt(decodeUtf8(b)))); return; }
    const cross = N.attribute(t.media, 'crossorigin');
    s.stop = load({ parts: N.url(p[HREF]), method: 'GET', headers: [], body: null, mode: cross === null ? 'same-origin' : 'cors', credentials: cross?.toLowerCase() === 'use-credentials' ? 'include' : 'same-origin', initiator: 'track', destination: 'track' }, (err, r) => {
      if (err || r.status >= 400) { over(null); return; }
      over(parseVtt(decodeUtf8(r.bytes ?? r.bytesFor ?? new Uint8Array(0))));
    });
  });
}
/** Reads what an address of a blob stands for at this moment. */
const blobText = (url) => new Promise((done) => load({ parts: N.url(url), method: 'GET', headers: [], body: null, mode: 'same-origin', credentials: 'same-origin' }, (err, r) => done(err ? null : r.bytes ?? r.bytesFor ?? new Uint8Array(0))));
/** Something about a `track` element or the children of a media element has changed. */
function trackChanged(e, why) {
  if (isMedia(e)) { if (e.querySelector(':scope > track') || trackLists.has(e)) refreshTracks(e); return; }
  const s = trackElement(e), t = trackStates.get(s.track);
  if (why === 'src') {
    if (s.ready === 1) setTimeout(() => N.fire(e, 'error'));
    const url = N.attribute(e, 'src'), p = url ? N.resolve(url) : null;
    // What a blob has is kept even if its address is given back.
    s.blob = p?.[PROTOCOL] === 'blob:' ? blobText(p[HREF]) : null;
    s.ready = 0;
    for (const c of t.all.splice(0)) Object.assign(cueStates.get(c), { track: null, active: false });
    cuesChanged(t);
    loadTrack(e);
  } else if (t.media) setTimeout(() => t.media && chooseTracks(t.media));
}

fill(cls('HTMLMediaElement'), {
  get textTracks() { refreshTracks(this); return mediaTracks(this).object; },
  addTextTrack(kind, label = '', language = '') {
    need(arguments, 1, 'addTextTrack', 'HTMLMediaElement');
    kind = `${kind}`;
    if (!KINDS_OF_TRACKS.includes(kind)) throw new TypeError(`Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '${kind}' is not a valid enum value of type TextTrackKind.`);
    const t = new TextTrack(SECRET, { kind, label: `${label}`, language: `${language}`, mode: 'hidden', chosen: true });
    mediaTracks(this).added.push(t);
    refreshTracks(this);
    return t;
  },
});

// ---- cues over time --------------------------------------------------------

/** Enters and leaves cues. `jumped` tells that time has not just gone by. */
function marchOn(e, jumped) {
  const l = trackLists.get(e);
  if (!l) return;
  const m = media(e);
  // Not before anything has been played, while the poster is shown.
  if (m.ready === 0 || m.seeking || m.shown !== m.id) return;
  const time = m.ended ? m.duration : now(m), last = jumped ? undefined : l.marched;
  l.marched = time;
  const all = [];
  l.known.forEach((t, k) => { const s = trackStates.get(t); if (s.mode !== 'disabled') for (const c of s.all) all.push([cueStates.get(c), c, k]); });
  const events = [];
  let pause = false;
  for (const [s, c, k] of all) {
    const is = s.start <= time && time < s.end;
    const missed = !is && !s.active && last !== undefined && !m.paused && s.start >= last && s.end <= time && last < time;
    if (is && !s.active || missed) events.push([s.start, k, c, 0]);
    if (!is && (s.active || missed)) { events.push([Math.max(s.start, s.end), k, c, 1]); pause ||= s.pause && last !== undefined; }
    s.active = is;
  }
  markTimes(e, l);
  if (!events.length) return;
  if (pause && !m.paused) e.pause();
  const order = new Map(all.map(([, c], i) => [c, i]));
  events.sort((a, b) => a[0] - b[0] || order.get(a[2]) - order.get(b[2]) || a[3] - b[3]);
  const touched = [...new Set(events.map((v) => v[1]))].sort((a, b) => a - b).map((k) => l.known[k]);
  const turn = m.turn;
  setTimeout(() => {
    for (const [, , c, leaves] of events) { if (m.turn !== turn) return; N.fire(c, leaves ? 'exit' : 'enter'); }
    for (const t of touched) { N.fire(t, 'cuechange'); const el = trackStates.get(t).element; if (el) N.fire(el, 'cuechange'); }
  });
  showCues(e);
}
/** How long it is from a time until something changes, in seconds. */
function untilCue(e, time) {
  const l = trackLists.get(e);
  let left = Infinity;
  for (const marks of l?.times ?? []) for (const m of marks) if (m[1] > time) left = Math.min(left, m[1] - time);
  if (l) for (const t of l.known) {
    const s = trackStates.get(t);
    if (s.mode !== 'disabled') for (const c of s.all) { const { start, end } = cueStates.get(c); for (const v of [start, end]) if (v > time && v - time < left) left = v - time; }
  }
  return left;
}
/** Nothing is active any more, as another file is loaded. */
function forgetCues(e) {
  const l = trackLists.get(e);
  if (!l) return;
  l.marched = undefined;
  for (const t of l.known) for (const c of trackStates.get(t).all) cueStates.get(c).active = false;
  showCues(e);
}
/** Draws the cues again before anyone looks. */
function showCues(e) {
  const l = trackLists.get(e);
  if (!l || l.drawing || !isVideo(e)) return;
  l.drawing = true;
  queueMicrotask(() => { l.drawing = false; drawCues(e, l); });
}
/** The style of an element, which the rules of the page have no say in. */
const setLook = (n, style) => { n.style.cssText = style; };
const styled = (tag, style) => { const n = document.createElement(tag); setLook(n, style); return n; };
/** Puts what the active cues say above a video (WebVTT §7). */
function drawCues(e, l) {
  const tracks = l.known.filter((t) => ['subtitles', 'captions'].includes(t.kind) && t.mode === 'showing');
  const all = !e.isConnected ? [] : tracks.flatMap((t, k) => trackStates.get(t).all.filter((c) => cueStates.get(c).active).map((c) => [t, k, cueStates.get(c)]));
  l.times = [];
  if (!all.length && !l.overlay) return;
  if (!l.overlay) {
    l.overlay = styled('div', 'position:relative;overflow:hidden;box-sizing:border-box;width:100%;height:100%;pointer-events:none;user-select:none');
    N.inside(e).append(l.overlay);
    l.sizes = new Map();
    // Fonts that come later and other sizes of the video move everything.
    l.watch = new ResizeObserver((list) => {
      if (list.some(({ target, contentRect: r }) => { const s = l.sizes.get(target); return !s || Math.abs(s[0] - r.width) > 0.01 || Math.abs(s[1] - r.height) > 0.01; })) showCues(e);
    });
    l.watch.observe(l.overlay);
  }
  const over = l.overlay;
  for (const n of l.sizes.keys()) if (n !== over) l.watch.unobserve(n);
  l.sizes.clear();
  over.replaceChildren();
  if (!all.length) return;
  const sizeOf = (n) => { const s = getComputedStyle(n); return [parseFloat(s.width) || 0, parseFloat(s.height) || 0]; };
  const [w, h] = sizeOf(over);
  l.sizes.set(over, [w, h]);
  if (!(w > 0 && h > 0)) return;
  const room = { left: 0, top: 0, right: w, bottom: h - (N.attribute(e, 'controls') !== null ? Math.min(36, h) : 0) };
  setLook(over, `position:relative;overflow:hidden;width:100%;height:100%;pointer-events:none;user-select:none;font:${Math.min(w, h) * 0.05}px sans-serif;letter-spacing:normal;word-spacing:normal;text-transform:none;text-indent:0;text-shadow:none;color:#fff;white-space:pre-line;direction:ltr;visibility:visible`);
  const places = new Map(), taken = [];
  for (const [t, k, c] of all) {
    let place = places.get(t);
    if (!place) {
      const holder = styled('div', 'display:contents');
      over.append(holder);
      place = N.inside(holder);
      const sheets = trackStates.get(t).sheets;
      if (sheets?.length) place.adoptedStyleSheets = sheets.map((text) => { const s = new CSSStyleSheet(); s.replaceSync(text); return s; });
      places.set(t, place);
    }
    drawCue(place, c, k, room, w, h, taken, sizeOf, l);
  }
  markTimes(e, l);
}
function drawCue(place, c, k, room, w, h, taken, sizeOf, l) {
  const tree = readCue(c.text), across = c.vertical !== '';
  const lineAuto = c.line === 'auto';
  const rtl = c.align === 'start' || c.align === 'end' ? isRtl(tree) : false;
  const align = c.align === 'start' ? rtl ? 'right' : 'left' : c.align === 'end' ? rtl ? 'left' : 'right' : c.align;
  const at = c.position === 'auto' ? align === 'left' ? 0 : align === 'right' ? 100 : 50 : c.position;
  const most = align === 'left' ? 100 - at : align === 'right' ? at : at <= 50 ? at * 2 : (100 - at) * 2;
  const size = Math.min(c.size, most), start = align === 'left' ? at : align === 'right' ? at - size : at - size / 2;
  const box = styled('div', '');
  const put = (x, y) => setLook(box, `position:absolute;unicode-bidi:plaintext;overflow-wrap:break-word;line-height:0;writing-mode:${across ? c.vertical === 'rl' ? 'vertical-rl' : 'vertical-lr' : 'horizontal-tb'};text-align:${c.align};left:${x}px;top:${y}px;${across ? `height:${size}%` : `width:${size}%`}`);
  const root = document.createElement('x-rustium-cue');
  root.setAttribute('part', '-rustium-cue');
  if (c.id) root.id = c.id;
  const marks = [];
  fillCue(root, tree.kids, marks);
  if (marks.some((m) => m[1] !== undefined)) l.times.push(marks);
  box.append(root);
  let x = across ? 0 : start / 100 * w, y = across ? start / 100 * h : 0;
  put(x, y);
  place.append(box);
  const [bw, bh] = sizeOf(box);
  l.sizes.set(box, [bw, bh]);
  l.watch.observe(box);
  const hits = (x, y) => taken.some((o) => x < o[2] - 0.01 && x + bw > o[0] + 0.01 && y < o[3] - 0.01 && y + bh > o[1] + 0.01);
  const fits = (x, y) => x >= -0.01 && y >= -0.01 && x + bw <= room.right + 0.01 && y + bh <= room.bottom + 0.01;
  const full = across ? room.right : room.bottom;
  if (c.snap || lineAuto) {
    const rects = [...root.getClientRects()], lines = new Set(rects.map((r) => Math.round((across ? r.left : r.top) * 4))).size || 1;
    let step = (across ? bw : bh) / lines, line = lineAuto ? -(k + 1) : Math.round(c.line);
    if (step > 0) {
      const flipped = c.vertical === 'rl';
      if (flipped) line = -(line + 1);
      let p = step * line;
      if (flipped) p += step - bw;
      if (line < 0) { p += full; step = -step; }
      const first = p;
      let turned = false, found = false;
      const free = (p) => across ? !hits(p, y) && p >= -0.01 && p + bw <= full + 0.01 : !hits(x, p) && p >= -0.01 && p + bh <= full + 0.01;
      const deep = across ? bw : bh, line1 = deep / lines;
      for (let i = 0; i < 2000; i++) {
        if (free(p)) { found = true; break; }
        if (step < 0 && (flipped ? p + deep - line1 : p) < 0 || step > 0 && (flipped ? p + deep : p + line1) > full + 0.01) {
          if (turned) break;
          p = first; step = -step; turned = true;
          continue;
        }
        p += step;
      }
      if (!found) { box.remove(); return; }
      if (across) x = p; else y = p;
    }
  } else {
    if (across) x = c.line / 100 * w; else y = c.line / 100 * h;
    if (hits(x, y) || !fits(x, y)) {
      // The nearest place that is free.
      const from = across ? x : y, [a, b, deep] = across ? [0, 2, bw] : [1, 3, bh];
      const spots = [0, (across ? room.right : room.bottom) - deep, ...taken.flatMap((o) => [o[b], o[a] - deep])];
      const good = spots.filter((p) => across ? !hits(p, y) && fits(p, y) : !hits(x, p) && fits(x, p)).sort((p, q) => Math.abs(p - from) - Math.abs(q - from));
      if (good.length) { if (across) x = good[0]; else y = good[0]; }
    }
  }
  put(x, y);
  taken.push([x, y, x + bw, y + bh]);
}
/** Whether the first letter with a direction goes from right to left. */
const isRtl = (tree) => { const s = JSON.stringify(tree.kids, (k, v) => k === 'value' || k === 'name' || k === 'classes' ? undefined : v).match(/\p{L}/u)?.[0]; return s !== undefined && /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/.test(s); };
function fillCue(into, kids, marks) {
  for (const k of kids) {
    if (typeof k === 'string') into.append(document.createTextNode(k));
    else if (k.time !== undefined) marks.push([null, k.time]);
    else {
      const n = document.createElement(k.name);
      n.setAttribute('part', '-rustium-cue');
      if (k.classes.length) n.className = k.classes.join(' ');
      if (k.name === 'v') { n.setAttribute('voice', k.value); n.title = k.value; } else if (k.name === 'lang') { n.setAttribute('lang', k.value); }
      marks.push([n, undefined]);
      fillCue(n, k.kids, marks);
      marks.push([n, undefined, true]);
      into.append(n);
    }
  }
}
/** Tells what has been said and what is still to come, by the times inside of cues. */
function markTimes(e, l) {
  if (!l.times?.length) return;
  const time = now(media(e));
  for (const marks of l.times) marks.forEach(([n, t, ends], i) => {
    if (!n || ends) return;
    const end = marks.findIndex((m) => m[0] === n && m[2]);
    const past = marks.some((m, j) => j > end && !m[0] && m[1] <= time), future = marks.some((m, j) => j < i && !m[0] && m[1] > time);
    N.setFlags(n, 3 << 13, past << 13 | future << 14);
  });
}

// ---- WebVTT ----------------------------------------------------------------

const VTT_SPACE = /[ \t\n\f\r]+/;
/** A timestamp at a place in some text, with the place after it. */
function vttTime(text, at) {
  const re = /(\d+):(\d+)(?::(\d+))?\.(\d+)/y;
  re.lastIndex = at;
  const m = re.exec(text);
  if (!m) return null;
  let [, a, b, c, f] = m;
  if (c === undefined) { if (a.length !== 2 || Number(a) > 59) return null; [a, b, c] = ['0', a, b]; }
  if (b.length !== 2 || c.length !== 2 || f.length !== 3 || Number(b) > 59 || Number(c) > 59) return null;
  return [Number(a) * 3600 + Number(b) * 60 + Number(c) + Number(f) / 1000, re.lastIndex];
}
/** The cues of a file, or `null` if it is not one. */
function parseVtt(text) {
  text = text.replace(/\0/g, '\uFFFD').replace(/\r\n?/g, '\n');
  if (!/^WEBVTT(?:[ \t\n]|$)/.test(text)) return null;
  const lines = text.split('\n'), out = [];
  if (lines[lines.length - 1] === '') lines.pop();
  let i = 1;
  out.sheets = [];
  const block = (header) => {
    let count = 0, style = false, buffer = '', arrow = false, cue = null, seen = false;
    for (; i < lines.length; i++) {
      const line = lines[i];
      count++;
      if (line.includes('-->')) {
        if (header || !(count === 1 || count === 2 && !arrow)) break;
        arrow = true;
        cue = vttTimings(line, buffer);
        if (cue) { buffer = ''; seen = true; }
      } else if (line === '') break;
      else {
        if (!header && count === 2 && !seen && !out.length && /^(?:STYLE|REGION)[ \t\f]*$/.test(buffer)) { style = buffer[0] === 'S'; buffer = ''; }
        buffer += (buffer === '' ? '' : '\n') + line;
      }
    }
    if (cue) { cueStates.get(cue).text = buffer; out.push(cue); } else if (style) out.sheets.push(buffer);
  };
  if (lines[1] !== '' && i < lines.length) block(true); else i++;
  while (i < lines.length) { while (lines[i] === '') i++; if (i < lines.length) block(false); }
  return out;
}
function vttTimings(line, id) {
  const skip = (at) => { while (/[ \t\f]/.test(line[at] ?? '')) at++; return at; };
  const a = vttTime(line, skip(0));
  if (!a) return null;
  const at = skip(a[1]);
  if (!line.startsWith('-->', at)) return null;
  const b = vttTime(line, skip(at + 3));
  if (!b) return null;
  const c = new VTTCue(a[0], b[0], ''), s = cueStates.get(c);
  s.id = id;
  const share = (v) => { const n = /^\d+(?:\.\d+)?%$/.test(v) ? parseFloat(v) : NaN; return n >= 0 && n <= 100 ? n : null; };
  for (const setting of line.slice(b[1]).split(VTT_SPACE)) {
    const k = setting.indexOf(':');
    if (k < 1 || k === setting.length - 1) continue;
    const name = setting.slice(0, k), value = setting.slice(k + 1), [first, side] = value.split(',', 2);
    if (name === 'vertical') { if (value === 'rl' || value === 'lr') s.vertical = value; }
    else if (name === 'line') {
      if (side !== undefined && !['start', 'center', 'end'].includes(side)) continue;
      const part = share(first);
      if (part !== null) { s.line = part; s.snap = false; } else if (/^-?\d+(?:\.\d+)?$/.test(first)) { s.line = Number(first); s.snap = true; }
    } else if (name === 'position') {
      if (side !== undefined && !['line-left', 'center', 'line-right'].includes(side)) continue;
      s.position = share(first) ?? s.position;
    } else if (name === 'size') s.size = share(value) ?? s.size;
    else if (name === 'align') { if (['start', 'center', 'end', 'left', 'right'].includes(value)) s.align = value; }
  }
  return c;
}
/** The text of a cue as a tree: `{ name, classes, value, kids }`, texts and times. */
function readCue(text) {
  const root = { name: '', classes: [], value: '', kids: [] }, open = [root], languages = [];
  if (text === '') root.kids.push('');
  let i = 0;
  while (i < text.length) {
    const top = open[open.length - 1];
    if (text[i] !== '<') {
      let end = text.indexOf('<', i);
      if (end < 0) end = text.length;
      top.kids.push(N.references(text.slice(i, end)));
      i = end;
      continue;
    }
    let end = text.indexOf('>', i);
    if (end < 0) end = text.length;
    const tag = text.slice(i + 1, end);
    i = end + 1;
    if (tag[0] === '/') {
      const name = tag.slice(1);
      if (open.length > 1 && name === top.name) { open.pop(); if (name === 'lang') languages.pop(); }
      else if (name === 'ruby' && top.name === 'rt') open.splice(-2);
    } else if (/\d/.test(tag[0] ?? '')) {
      const t = vttTime(tag, 0);
      if (t && t[1] === tag.length) top.kids.push({ time: t[0] });
    } else {
      const m = /^([^\t\n\f .]*)((?:\.[^\t\n\f .]*)*)([^]*)$/.exec(tag);
      const name = m[1], classes = m[2].split('.').filter(Boolean), value = N.references(m[3]).trim().replace(/[ \t\n\f\r]+/g, ' ');
      if (!['c', 'i', 'b', 'u', 'ruby', 'rt', 'v', 'lang'].includes(name) || name === 'rt' && top.name !== 'ruby') continue;
      const n = { name, classes, value: name === 'v' || name === 'lang' ? value : '', kids: [] };
      top.kids.push(n);
      open.push(n);
      if (name === 'lang') languages.push(value);
    }
  }
  return root;
}
const vttClock = (t) => { const ms = Math.round(t * 1000), two = (n) => `${Math.floor(n)}`.padStart(2, '0'); return `${two(ms / 3600000)}:${two(ms / 60000 % 60)}:${two(ms / 1000 % 60)}.${`${ms % 1000}`.padStart(3, '0')}`; };
function cueToHtml(tree) {
  const put = (into, kids) => {
    for (const k of kids) {
      if (typeof k === 'string') into.append(document.createTextNode(k));
      else if (k.time !== undefined) into.append(document.createProcessingInstruction('timestamp', vttClock(k.time)));
      else {
        const e = document.createElement({ c: 'span', v: 'span', lang: 'span' }[k.name] ?? k.name);
        if (k.classes.length) e.className = k.classes.join(' ');
        if (k.name === 'v') e.title = k.value; else if (k.name === 'lang') e.lang = k.value;
        put(e, k.kids);
        into.append(e);
      }
    }
    return into;
  };
  return put(document.createDocumentFragment(), tree.kids);
}
