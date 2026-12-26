// ---- animations ----------------------------------------------------------
{
const op = (name, id, ...rest) => { const v = N.anim(name, id, ...rest); settle(); return v; };
const known = new Map(), lively = new Set(); // The objects of animations by number, weakly unless something may still happen to them.
const effects = new Map(), internals = new WeakMap(), effectOf = new WeakMap();
const PRIVATE = Symbol('private');
const invalid = (m) => error('InvalidStateError', m);

/** What an animation promises. */
class Later {
  constructor(a) { this.a = a; this.renew(); }
  renew() { this.done = false; const r = Promise.withResolvers(); this.promise = r.promise; this.r = r; r.promise.catch(() => {}); }
  resolve() { if (!this.done) { this.done = true; this.r.resolve(this.a); } }
  reject(e) { this.done = true; this.r.reject(e); }
}
function finishEvent(a, s, kind) {
  const e = new AnimationPlaybackEvent(kind, { currentTime: kind === 'cancel' ? null : a.currentTime, timelineTime: a.timeline?.currentTime ?? null });
  N.fire(a, e);
}
function finishNow(a, s) {
  if (N.anim('state', s.id) !== 'finished') return;
  if (s.finished.done) return;
  s.finished.resolve();
  const now = a.currentTime, at = a.timeline?.currentTime ?? null;
  s.events.push(['finish', now, at]);
  schedule(a, s);
}
function schedule(a, s) {
  if (s.scheduled) return;
  s.scheduled = true; lively.add(a);
  const send = () => { s.scheduled = false; for (const [k, currentTime, timelineTime] of s.events.splice(0)) N.fire(a, new AnimationPlaybackEvent(k, { currentTime, timelineTime })); if (!s.scheduled && a.playState !== 'running') lively.delete(a); };
  s.inFrame ? frameEvents.push(send) : setTimeout(send);
}
const frameEvents = [];
let inFrame = false;
/** Brings the promises up to date with what has happened. */
function settle() {
  for (let l; (l = N.anim('notes')) !== null;) for (let i = 0; i < l.length; i += 2) {
    const a = known.get(l[i])?.deref();
    if (!a) continue;
    const s = internals.get(a); s.inFrame = inFrame;
    switch (l[i + 1]) {
      case 'waiting': if (s.ready.done) s.ready.renew(); lively.add(a); break;
      case 'ready': s.ready.resolve(); break;
      case 'finished': queueMicrotask(() => { s.inFrame = inFrame; finishNow(a, s); }); break;
      case 'finish': finishNow(a, s); break;
      case 'unfinished': if (s.finished.done) s.finished.renew(); lively.add(a); break;
      case 'cancel': {
        const e = () => error('AbortError', 'The user aborted a request.');
        if (!s.ready.done) { s.ready.reject(e()); } s.ready.renew(); s.ready.resolve();
        if (!s.finished.done) s.finished.reject(e());
        s.finished.renew();
        s.events.push(['cancel', null, a.timeline?.currentTime ?? null]); schedule(a, s);
      }
    }
  }
}
register('animationsMoved', (l) => {
  inFrame = true;
  settle();
  const css = [];
  for (let i = 0; i < l.length; i += 6) {
    const [n, transition, kind, name, elapsedTime, pseudoElement] = l.slice(i, i + 6);
    css.push(() => N.fire(n, transition ? new TransitionEvent(kind, { propertyName: name, elapsedTime, pseudoElement, bubbles: true, cancelable: true })
      : new AnimationEvent(kind, { animationName: name, elapsedTime, pseudoElement, bubbles: true, cancelable: !kind.endsWith('cancel') })));
  }
  frameEvents.push(...css);
});
// Promises come before events.
register('animationEvents', () => { inFrame = false; for (const f of frameEvents.splice(0)) f(); });
const { AnimationEvent, TransitionEvent } = global;

class AnimationPlaybackEvent extends Event {
  #c; #t;
  constructor(type, init = {}) { super(type, init); const t = (v) => v == null ? null : v instanceof global.CSSNumericValue ? v : +v; this.#c = t(init?.currentTime); this.#t = t(init?.timelineTime); }
  get currentTime() { return this.#c; } get timelineTime() { return this.#t; }
}
expose('AnimationPlaybackEvent', AnimationPlaybackEvent);

class AnimationTimeline { constructor(k) { if (k !== PRIVATE) throw new TypeError('Illegal constructor'); } get currentTime() { return null; } get duration() { return null; } }
expose('AnimationTimeline', AnimationTimeline);
class DocumentTimeline extends AnimationTimeline {
  #origin; #dead = false;
  constructor(options = {}, dead) {
    super(PRIVATE);
    const o = options?.originTime ?? 0; const n = +o;
    if (!isFinite(n)) throw new TypeError("Failed to construct 'DocumentTimeline': The provided double value is non-finite.");
    this.#origin = n; this.#dead = dead === PRIVATE;
  }
  get currentTime() { return this.#dead ? null : N.anim('now') - this.#origin; }
}
expose('DocumentTimeline', DocumentTimeline);
// ---- timelines that go by scrolling ----
const numbers = new WeakMap(), madeOf = new Map(); // The numbers of such timelines, and the objects for them.
const percent = (v) => v === null || v === undefined ? null : global.CSS.percent(v);
const AXES = ['block', 'inline', 'x', 'y'];
const readAxis = (o) => o.axis === undefined ? 'block' : oneOf(o.axis, AXES, 'ScrollAxis');
class ScrollTimeline extends AnimationTimeline {
  #source; #axis;
  constructor(options = {}, id, info) {
    super(PRIVATE);
    if (options === PRIVATE) { if (id !== null) keepTimeline(this, id); this.#source = info?.[1]; this.#axis = info?.[2]; return; }
    const o = options ?? {}, axis = readAxis(o), source = o.source;
    if (source !== undefined && source !== null && !(source instanceof Element)) throw new TypeError("Failed to construct 'ScrollTimeline': Failed to read the 'source' property from 'ScrollTimelineOptions': Failed to convert value to 'Element'.");
    this.#axis = axis; this.#source = source === undefined ? document.scrollingElement : source;
    keepTimeline(this, N.anim('timeline', null, false, this.#source, axis));
  }
  get source() { return this.#source ?? null; }
  get axis() { return this.#axis; }
  get currentTime() { return percent(N.anim('timelineNow', numbers.get(this))); }
  get duration() { return percent(100); }
}
function keepTimeline(t, id) { numbers.set(t, id); madeOf.set(id, new WeakRef(t)); }
expose('ScrollTimeline', ScrollTimeline);
Object.defineProperty(ScrollTimeline, 'length', { value: 0, configurable: true });
const insetText = (v) => {
  if (v === undefined || v === null || v === 'auto') return 'auto';
  if (v instanceof global.CSSStyleValue) v = [v];
  if (typeof v === 'string') { if (!global.CSS.supports('view-timeline-inset', v)) throw new TypeError(`Invalid inset`); return v; }
  const l = [...v];
  if (!l.length || l.length > 2) throw new TypeError('Invalid inset');
  return l.map((x) => {
    if (x === 'auto') return x;
    if (typeof x === 'string') x = global.CSSNumericValue.parse(x);
    if (x instanceof global.CSSKeywordValue) { if (x.value !== 'auto') throw new TypeError('Invalid inset'); return 'auto'; }
    if (!(x instanceof global.CSSNumericValue) || !global.CSS.supports('view-timeline-inset', `${x}`)) throw new TypeError('Invalid inset');
    return `${x}`;
  }).join(' ');
};
class ViewTimeline extends ScrollTimeline {
  #subject; #axis;
  constructor(options = {}, id, info) {
    if (options === PRIVATE) { super(PRIVATE, id); this.#subject = info[1]; this.#axis = info[2]; return; }
    const o = options ?? {}, axis = readAxis(o), subject = o.subject;
    if (subject !== undefined && subject !== null && !(subject instanceof Element)) throw new TypeError("Failed to construct 'ViewTimeline': Failed to read the 'subject' property from 'ViewTimelineOptions': Failed to convert value to 'Element'.");
    const inset = insetText(o.inset);
    super(PRIVATE, null); this.#subject = subject ?? null; this.#axis = axis;
    // Lengths can depend on the element.
    let used = inset;
    if (/[a-z]{2}/i.test(inset.replace(/auto|px/g, '')) && this.#subject) used = inset.replace(/(-?[\d.]+)(em|rem|ex|ch|v[hw]|vmin|vmax|cm|mm|in|pt|pc|q)\b/gi, (_, n, u) => `${N.lengthOf ? N.lengthOf(this.#subject, _) : toPx(this.#subject, +n, u.toLowerCase())}px`);
    keepTimeline(this, N.anim('timeline', null, true, this.#subject, axis, used));
  }
  get subject() { return this.#subject; }
  get source() { return N.anim('timelineInfo', numbers.get(this))?.[3] ?? null; }
  get axis() { return this.#axis; }
  get startOffset() { this.#subject; const v = N.anim('timelineInfo', numbers.get(this))?.[4] ?? null; return v === null ? null : global.CSS.px(v); }
  get endOffset() { this.#subject; const v = N.anim('timelineInfo', numbers.get(this))?.[5] ?? null; return v === null ? null : global.CSS.px(v); }
}
expose('ViewTimeline', ViewTimeline);
Object.defineProperty(ViewTimeline, 'length', { value: 1, configurable: true });
function toPx(n, v, unit) {
  const size = (n) => parseFloat(global.getComputedStyle(n).fontSize), fixed = { cm: 96 / 2.54, mm: 9.6 / 2.54, in: 96, pt: 4 / 3, pc: 16, q: 2.4 / 2.54 };
  switch (unit) {
    case 'em': return v * size(n); case 'rem': return v * size(document.documentElement); case 'ex': case 'ch': return v * size(n) / 2;
    case 'vh': return v * global.innerHeight / 100; case 'vw': return v * global.innerWidth / 100;
    case 'vmin': return v * Math.min(global.innerHeight, global.innerWidth) / 100; case 'vmax': return v * Math.max(global.innerHeight, global.innerWidth) / 100;
    default: return v * fixed[unit];
  }
}
/** The object for a timeline that a style sheet has made. */
function timelineObject(id) {
  if (id === null) return null;
  if (id === 0) return timeline;
  const old = madeOf.get(id)?.deref();
  if (old) return old;
  const info = N.anim('timelineInfo', id);
  return info[0] ? new ViewTimeline(PRIVATE, id, info) : new ScrollTimeline(PRIVATE, id, info);
}
/** What animations call a timeline: none, that of the page or a number. */
const clockOf = (t) => t instanceof ScrollTimeline ? numbers.get(t) : t === null || t.currentTime === null ? null : 0;
/** A place on a timeline, from its text. */
function placeOf(s) {
  if (s === 'normal') return s;
  const m = /^([a-z][a-z-]*)?(?:\s+|$|^)(.*)$/.exec(s), name = m && !m[1]?.startsWith('calc') ? m[1] ?? null : null, rest = name ? s.slice(name.length).trim() : s;
  return { rangeName: name ?? 'none', offset: rest ? global.CSSNumericValue.parse(rest) : null };
}
const place = (v, end) => {
  const o = placeOf(v);
  if (typeof o === 'object') { o.offset ??= percent(end ? 100 : 0); if (o.rangeName === 'none') o.rangeName = null; }
  return o;
};
/** The text of a place that a script gives. */
function placeText(v, n) {
  if (typeof v === 'object' && v !== null && !(v instanceof global.CSSNumericValue)) {
    if (v instanceof global.CSSKeywordValue) return v.value;
    const name = v.rangeName, offset = v.offset;
    if (offset !== undefined && offset !== null && !(offset instanceof global.CSSNumericValue)) throw new TypeError('CSSNumericValue must be a length or percentage for animation range.');
    return `${name === undefined || name === null || name === 'none' ? '' : name}${offset === undefined || offset === null ? '' : ` ${offset}`}`.trim() || 'normal';
  }
  return `${v}`;
}
const timeline = new DocumentTimeline(), timelines = new WeakMap([[document, timeline]]);

// ---- timing ----
const finite = (v, what) => { const n = +v; if (!isFinite(n)) throw new TypeError(`The provided ${what} value is non-finite.`); return n; };
const oneOf = (v, list, what) => { v = `${v}`; if (!list.includes(v)) throw new TypeError(`The provided value '${v}' is not a valid enum value of type ${what}.`); return v; };
const FILL = ['none', 'forwards', 'backwards', 'both', 'auto'], DIRECTION = ['normal', 'reverse', 'alternate', 'alternate-reverse'], COMPOSITE = ['replace', 'add', 'accumulate'];
function easing(v) {
  const e = N.anim('easing', null, `${v}`);
  if (e === null) throw new TypeError(`'${v}' is not a valid value for easing`);
  return e;
}
/** Reads the members that are there, in the order that Web IDL reads them. */
function readTiming(o) {
  const t = {};
  if (o === undefined || o === null) return t;
  if (typeof o !== 'object' && typeof o !== 'function') throw new TypeError('The provided value is not of type \'EffectTiming\'.');
  const get = (k, f) => { const v = o[k]; if (v !== undefined) t[k] = f(v); };
  get('delay', (v) => finite(v, 'double')); get('direction', (v) => oneOf(v, DIRECTION, 'PlaybackDirection'));
  get('duration', (v) => {
    if (typeof v === 'string' || typeof v === 'object' && v !== null) { if (`${v}` === 'auto') return 'auto'; if (typeof v === 'string') throw new TypeError(`'${v}' is not a valid duration`); }
    const n = +v; if (!(n >= 0)) throw new TypeError('duration must be non-negative or auto'); return n;
  });
  get('easing', (v) => `${v}`); get('endDelay', (v) => finite(v, 'double')); get('fill', (v) => oneOf(v, FILL, 'FillMode'));
  get('iterationStart', (v) => { const n = finite(v, 'double'); if (n < 0) throw new TypeError('iterationStart must be non-negative.'); return n; });
  get('iterations', (v) => { const n = +v; if (!(n >= 0)) throw new TypeError('iterationCount must be non-negative.'); return n; });
  if (t.easing !== undefined) t.easing = easing(t.easing);
  return t;
}
const timingOf = (id) => {
  const [delay, endDelay, iterationStart, iterations, duration, direction, fill, e, autoDuration, autoFill] = N.anim('timing', id);
  return { delay, endDelay, fill: autoFill ? 'auto' : fill, iterationStart, iterations, duration: autoDuration ? 'auto' : duration, direction, easing: e };
};
function setTiming(id, t) {
  const o = { ...timingOf(id), ...t };
  op('setTiming', id, [o.delay, o.endDelay, o.iterationStart, o.iterations, o.duration === 'auto' ? 0 : o.duration, o.direction, o.fill === 'auto' ? 'none' : o.fill, o.easing, o.duration === 'auto', o.fill === 'auto']);
}

// ---- keyframes ----
const kebab = (k) => k === 'cssFloat' ? 'float' : k === 'cssOffset' ? 'offset' : k.startsWith('--') ? k : k.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
const camel = (k) => k === 'float' ? 'cssFloat' : k === 'offset' ? 'cssOffset' : k.startsWith('--') ? k : k.replace(/^-(?=webkit-)/, '').replace(/-([a-z])/g, (_, c) => c.toUpperCase());
let probe;
const animatable = (k) => k.startsWith('--') || !k.includes('-') && !/^(animation|transition)/.test(k) && (k === 'cssFloat' || k === 'cssOffset' || k !== 'offset' && k !== 'float' && (probe ??= global.getComputedStyle(document.documentElement ?? document.createElement('a')), k in probe) && typeof probe[k] === 'string');
const offsetOf = (v) => {
  if (v === undefined || v === null || typeof v === 'number') return v === undefined || v === null ? null : finite(v, 'double');
  const isPlace = typeof v === 'object' || typeof v === 'string' && !(v.trim() !== '' && isFinite(+v));
  if (!isPlace) return finite(v, 'double');
  // A place on the timeline.
  if (v instanceof global.CSSUnitValue && v.unit === 'percent') return v.value / 100;
  const s = placeText(v);
  if (typeof v === 'string' && !/^\s*[a-z-]+\s/i.test(s)) {
    let n; try { n = global.CSSNumericValue.parse(s); n = n.to('percent').value / 100; } catch { throw new TypeError('Invalid keyframe offset.'); }
    return n;
  }
  if (!/^\s*[a-z-]+\s+\S/i.test(s) || !global.CSS.supports('animation-range-start', s)) throw new TypeError('Invalid keyframe offset.');
  try { global.CSSNumericValue.parse(s.trim().replace(/^\S+\s+/, '')).to('percent'); } catch { throw new TypeError('Invalid keyframe offset.'); }
  return s;
};
const listOf = (v, f) => v !== null && typeof v === 'object' && callable(v[Symbol.iterator]) ? [...v].map(f) : [f(v)];
/** Offset, known position, easing, composite, then properties and values. */
function readKeyframes(input) {
  if (input === null || input === undefined) return [];
  if (typeof input !== 'object' && typeof input !== 'function') throw new TypeError('Keyframes must be specified as an object or a sequence.');
  let out = [];
  const iterate = input[Symbol.iterator];
  if (iterate !== undefined && iterate !== null) {
    if (!callable(iterate)) throw new TypeError('The object is not iterable.');
    const it = Reflect.apply(iterate, input, []);
    if (it === null || typeof it !== 'object') throw new TypeError('Result of the Symbol.iterator method is not an object');
    for (;;) {
      const r = it.next();
      if (r === null || typeof r !== 'object') throw new TypeError(`Iterator result ${r} is not an object`);
      if (r.done) break;
      const f = r.value;
      if (f !== null && f !== undefined && typeof f !== 'object' && typeof f !== 'function') throw new TypeError('Keyframes must be objects.');
      const k = { offset: null, at: null, easing: 'linear', composite: 'auto', props: [] };
      if (f) {
        const c = f.composite; if (c !== undefined) k.composite = oneOf(c, [...COMPOSITE, 'auto'], 'CompositeOperationOrAuto');
        const e = f.easing; if (e !== undefined) k.easing = `${e}`;
        k.offset = offsetOf(f.offset);
        for (const p of Object.keys(f).filter(animatable).sort()) k.props.push([kebab(p), `${f[p]}`]);
      }
      out.push(k);
    }
  } else {
    const c = input.composite, e = input.easing, o = input.offset;
    const composites = c === undefined ? [] : listOf(c, (v) => oneOf(v, [...COMPOSITE, 'auto'], 'CompositeOperationOrAuto'));
    const easings = e === undefined ? [] : listOf(e, (v) => `${v}`);
    const offsets = o === undefined ? [] : o === null ? [null] : listOf(o, offsetOf);
    for (const p of Object.keys(input).filter(animatable).sort()) {
      const v = listOf(input[p], (x) => `${x}`);
      v.forEach((x, i) => out.push({ offset: null, at: v.length === 1 ? 1 : i / (v.length - 1), props: [[kebab(p), x]] }));
    }
    out.sort((a, b) => a.at - b.at);
    const merged = [];
    for (const k of out) { const l = merged.at(-1); if (l && l.at === k.at) l.props.push(...k.props); else merged.push(k); }
    out = merged;
    if (offsets.length) out.forEach((k) => { k.at = null; });
    offsets.forEach((v, i) => { if (out[i]) out[i].offset = v; });
    const es = easings.length ? easings : ['linear'];
    out.forEach((k, i) => { k.easing = es[i % es.length]; k.composite = composites.length ? composites[i % composites.length] : 'auto'; });
    for (const x of es.slice(out.length)) easing(x);
  }
  let last = -Infinity;
  for (const k of out) {
    if (k.offset === null || typeof k.offset === 'string') continue;
    if (k.offset < 0 || k.offset > 1) throw new TypeError('Offsets must be null or in the range [0,1].');
    if (k.offset < last) throw new TypeError('Offsets must be monotonically non-decreasing.');
    last = k.offset;
  }
  for (const k of out) k.easing = easing(k.easing);
  return out.map((k) => [k.offset, k.at, k.easing, k.composite, ...k.props.flat()]);
}
const PSEUDO = /^::?(before|after)$|^::(marker|checkmark|picker-icon|placeholder|file-selector-button|backdrop|scroll-marker(-group)?|scroll-button\((up|down|left|right|(block|inline)-(start|end))\)|first-line|first-letter|selection|view-transition(-[\w-]+\(.*\))?|highlight\(.*\))$/i;
function pseudoOf(v) {
  if (v === null || v === undefined) return null;
  v = `${v}`;
  if (!PSEUDO.test(v)) throw error('SyntaxError', `'${v}' is not a valid pseudo-element.`);
  return (/^::view-transition-/i.test(v) ? v : v.toLowerCase()).replace(/^:(?!:)/, '::');
}
register('transitionStep', () => lazily(9).step());

class AnimationEffect {
  #i;
  constructor(k, id) { if (k !== PRIVATE) throw new TypeError('Illegal constructor'); this.#i = id; effectOf.set(this, id); effects.set(id, new WeakRef(this)); }
  getTiming() { N.anim('timing', this.#i); return timingOf(this.#i); }
  getComputedTiming() {
    const t = timingOf(this.#i), [localTime, progress, currentIteration, activeDuration, endTime, stretched] = N.anim('moment', this.#i);
    if (t.duration === 'auto') t.duration = 0;
    if (t.fill === 'auto') t.fill = 'none';
    if (stretched !== null) return { ...t, duration: percent(stretched), activeDuration: percent(activeDuration), currentIteration, endTime: percent(endTime), localTime: percent(localTime), progress };
    return { ...t, activeDuration, currentIteration, endTime, localTime, progress };
  }
  updateTiming(o = {}) {
    const t = readTiming(o);
    if (t.iterations === Infinity && N.anim('moment', this.#i)[5] !== null) throw new TypeError('iterations must be finite for animations with a timeline that has an end.');
    setTiming(this.#i, t);
  }
}
expose('AnimationEffect', AnimationEffect);
class KeyframeEffect extends AnimationEffect {
  #i; #p = null; #t = null;
  constructor(target, keyframes, options = {}) {
    const wrap = target === PRIVATE;
    if (!wrap && arguments.length === 0) throw new TypeError("Failed to construct 'KeyframeEffect': 1 argument required, but only 0 present.");
    super(PRIVATE, wrap ? keyframes : N.anim('effect'));
    this.#i = effectOf.get(this);
    if (wrap) { const [e, p] = N.anim('target', this.#i); this.#t = e; this.#p = p || null; return; }
    if (arguments.length === 1 && #i in Object(target)) {
      const f = target.#i; this.#t = target.#t; this.#p = target.#p;
      N.anim('setTarget', this.#i, this.#t, this.#p ?? ''); setTiming(this.#i, timingOf(f)); op('setFrames', this.#i, N.anim('frames', f)); op('setComposite', this.#i, N.anim('composite', f));
      return;
    }
    if (arguments.length < 2) throw new TypeError("Failed to construct 'KeyframeEffect': parameter 1 is not of type 'KeyframeEffect'.");
    if (target !== null && target !== undefined && !(target instanceof Element)) throw new TypeError("Failed to construct 'KeyframeEffect': parameter 1 is not of type 'Element'.");
    const object = options !== null && typeof options === 'object';
    const composite = object && options.composite !== undefined ? oneOf(options.composite, COMPOSITE, 'CompositeOperation') : 'replace';
    if (object && options.iterationComposite !== undefined) oneOf(options.iterationComposite, ['replace', 'accumulate'], 'IterationCompositeOperation');
    this.#p = object ? pseudoOf(options.pseudoElement) : null;
    const t = readTiming(object ? options : options === undefined || options === null ? {} : { duration: options });
    this.#t = target ?? null;
    N.anim('setTiming', this.#i, [0, 0, 0, 1, 0, 'normal', 'none', 'linear', true, true]);
    setTiming(this.#i, t);
    N.anim('setFrames', this.#i, readKeyframes(keyframes));
    N.anim('setComposite', this.#i, composite);
    N.anim('setTarget', this.#i, this.#t, this.#p ?? '');
  }
  get target() { return this.#t; }
  set target(v) { if (v !== null && v !== undefined && !(v instanceof Element)) throw new TypeError("Failed to set the 'target' property on 'KeyframeEffect': Failed to convert value to 'Element'."); this.#t = v ?? null; op('setTarget', this.#i, this.#t, this.#p ?? ''); }
  get pseudoElement() { return this.#p; } set pseudoElement(v) { this.#p = pseudoOf(v); op('setTarget', this.#i, this.#t, this.#p ?? ''); }
  get composite() { return N.anim('composite', this.#i); } set composite(v) { v = `${v}`; if (COMPOSITE.includes(v)) op('setComposite', this.#i, v); }
  get iterationComposite() { return 'replace'; } set iterationComposite(v) {}
  getKeyframes() {
    return N.anim('frames', this.#i).map(([offset, computedOffset, easing, composite, ...p]) => {
      const o = { offset: typeof offset === 'string' ? place(offset) : offset, computedOffset, easing, composite };
      for (let i = 0; i < p.length; i += 2) o[camel(p[i])] = p[i + 1];
      return o;
    });
  }
  setKeyframes(k) { op('setFrames', this.#i, readKeyframes(k)); }
}
expose('KeyframeEffect', KeyframeEffect);
const effectObject = (id) => id === null ? null : effects.get(id)?.deref() ?? new KeyframeEffect(PRIVATE, id);

class Animation extends EventTarget {
  #i; #s; #e; #t; #own; #id = ''; #replace = 'active';
  constructor(effect = null, tl = timeline, id, number) {
    super();
    const wrap = id === PRIVATE;
    if (!wrap) {
      if (effect !== null && effect !== undefined && !(effect instanceof AnimationEffect)) throw new TypeError("Failed to construct 'Animation': parameter 1 is not of type 'AnimationEffect'.");
      if (tl !== null && !(tl instanceof AnimationTimeline)) throw new TypeError("Failed to construct 'Animation': parameter 2 is not of type 'AnimationTimeline'.");
    }
    this.#i = wrap ? number : N.anim('animation');
    this.#s = { id: this.#i, ready: new Later(this), finished: new Later(this), events: [], scheduled: false, inFrame: false };
    internals.set(this, this.#s); known.set(this.#i, new WeakRef(this));
    if (!wrap || !N.anim('pending', this.#i)) this.#s.ready.resolve();
    this.#t = tl;
    if (!wrap) { const c = clockOf(tl); if (c !== 0) N.anim('setTimeline', this.#i, c); }
    this.#own = !wrap;
    this.#e = wrap ? effect : null;
    if (wrap && N.anim('state', this.#i) === 'finished') this.#s.finished.resolve();
    if (!wrap && effect) this.effect = effect;
  }
  get effect() { return this.#e; }
  set effect(v) {
    if (v !== null && v !== undefined && !(v instanceof AnimationEffect)) throw new TypeError("Failed to set the 'effect' property on 'Animation': Failed to convert value to 'AnimationEffect'.");
    v ??= null; if (v === this.#e) return;
    if (this.#e) owners.delete(this.#e);
    if (v) { const o = owners.get(v); if (o && o !== this) o.#e = null; owners.set(v, this); }
    this.#e = v; op('setEffect', this.#i, v ? effectOf.get(v) : null);
  }
  get timeline() { return this.#own ? this.#t : this.#t = timelineObject(N.anim('clock', this.#i)); }
  get #finite() { return this.timeline instanceof ScrollTimeline; }
  #time(v) {
    if (v === null || v === undefined) return null;
    if (!this.#finite) return time(v);
    if (typeof v === 'object' && v.unit === 'percent') return v.value;
    if (typeof v !== 'object') throw error('NotSupportedError', 'Invalid time value. Progress based animations require percentage values.');
    throw new TypeError('Invalid time value. Progress based animations require percentage values.');
  }
  set timeline(v) { if (v !== null && !(v instanceof AnimationTimeline)) throw new TypeError("Failed to set the 'timeline' property on 'Animation': Failed to convert value to 'AnimationTimeline'."); this.#t = v; this.#own = true; op('setTimeline', this.#i, clockOf(v)); }
  get rangeStart() { return place(N.anim('range', this.#i, 0), 0); } set rangeStart(v) { this.#range(0, v); }
  get rangeEnd() { return place(N.anim('range', this.#i, 1), 1); } set rangeEnd(v) { this.#range(1, v); }
  #range(end, v) { let s = placeText(v); const n = this.#e?.target; if (n) s = s.replace(/(-?[\d.]+)(em|rem|ex|ch|v[hw]|vmin|vmax|cm|mm|in|pt|pc|q)\b/gi, (_, x, u) => `${toPx(n, +x, u.toLowerCase())}px`); if (!op('setRange', this.#i, end, s)) throw new TypeError(`Animation range ${end ? 'end' : 'start'} is not valid.`); }
  get startTime() { const v = N.anim('start', this.#i); return this.#finite ? percent(v) : v; }
  set startTime(v) { op('setStart', this.#i, this.#time(v)); }
  get currentTime() { const v = N.anim('current', this.#i); return this.#finite ? percent(v) : v; }
  set currentTime(v) {
    v = this.#time(v);
    if (v === null) { if (N.anim('current', this.#i) !== null) throw new TypeError("Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved"); return; }
    op('setCurrent', this.#i, v);
  }
  get playbackRate() { return N.anim('rate', this.#i); } set playbackRate(v) { op('setRate', this.#i, finite(v, 'double')); }
  get playState() { return N.anim('state', this.#i); }
  get pending() { return N.anim('pending', this.#i); }
  get replaceState() { return this.#replace; }
  get ready() { this.pending; settle(); return this.#s.ready.promise; } get finished() { this.pending; settle(); return this.#s.finished.promise; }
  get id() { return this.#id; } set id(v) { this.#id = `${v}`; }
  get overallProgress() { const t = N.anim('current', this.#i), m = this.#e ? N.anim('moment', effectOf.get(this.#e)) : null, e = m ? m[4] : 0; return t === null ? null : e === 0 ? (t < 0 ? 0 : 1) : e === Infinity ? 0 : Math.min(Math.max(t / e, 0), 1); }
  play() { if (!op('play', this.#i)) throw invalid("Failed to execute 'play' on 'Animation': Cannot play reversed Animation with infinite target effect end."); }
  pause() { if (!op('pause', this.#i)) throw invalid("Failed to execute 'pause' on 'Animation': Cannot pause, Animation has infinite target effect end."); }
  finish() { if (!op('finish', this.#i)) throw invalid(`Failed to execute 'finish' on 'Animation': Cannot finish Animation with ${this.playbackRate === 0 ? 'a playbackRate of 0' : 'an infinite target effect end'}.`); }
  cancel() { op('cancel', this.#i); }
  reverse() {
    const tl = this.timeline; if (tl === null || tl.currentTime === null) throw invalid("Failed to execute 'reverse' on 'Animation': Cannot reverse an animation with no active timeline");
    if (!op('reverse', this.#i)) throw invalid("Failed to execute 'reverse' on 'Animation': Cannot play reversed Animation with infinite target effect end.");
  }
  updatePlaybackRate(v) { op('updateRate', this.#i, finite(v, 'double')); }
  persist() { this.#replace = 'persisted'; }
  commitStyles() {
    const e = this.#e, t = e?.target;
    if (!t || e.pseudoElement) throw error('NoModificationAllowedError', "Failed to execute 'commitStyles' on 'Animation': Animated element is not a valid target.");
    if (!t.style) throw error('NoModificationAllowedError', "Failed to execute 'commitStyles' on 'Animation': Animated element is not styled.");
    if (!t.getClientRects().length) throw invalid("Failed to execute 'commitStyles' on 'Animation': Target element is not rendered.");
    const s = global.getComputedStyle(t), l = new Set(e.getKeyframes().flatMap((k) => Object.keys(k).slice(4).map(kebab)));
    const v = [...l].map((p) => [p, s.getPropertyValue(p)]);
    for (const [p, x] of v) t.style.setProperty(p, x);
  }
}
const owners = new WeakMap();
const time = (v) => { if (v === null || v === undefined) return null; if (typeof v === 'object' && 'unit' in v) { if (v.unit === 'ms') return v.value; if (v.unit === 's') return v.value * 1000; throw new TypeError('CSSNumericValue must be a time.'); } return finite(v, 'double'); };
N.handlers(Animation.prototype, ['finish', 'cancel', 'remove']);
Object.defineProperty(Animation, 'length', { value: 0, configurable: true });
expose('Animation', Animation);
class CSSAnimation extends Animation { #n; constructor(k, e, id, n) { if (k !== PRIVATE) throw new TypeError('Illegal constructor'); super(e, timeline, PRIVATE, id); this.#n = n; } get animationName() { return this.#n; } }
expose('CSSAnimation', CSSAnimation);
class CSSTransition extends Animation { #n; constructor(k, e, id, n) { if (k !== PRIVATE) throw new TypeError('Illegal constructor'); super(e, timeline, PRIVATE, id); this.#n = n; } get transitionProperty() { return this.#n; } }
expose('CSSTransition', CSSTransition);

function objectOf(id) {
  const old = known.get(id)?.deref();
  if (old) return old;
  const [kind, name, effect] = N.anim('wrap', id), e = effectObject(effect);
  const a = kind === 1 ? new CSSAnimation(PRIVATE, e, id, name) : kind === 2 ? new CSSTransition(PRIVATE, e, id, name) : new Animation(e, timeline, PRIVATE, id);
  if (e) owners.set(e, a);
  lively.add(a);
  return a;
}
const listed = (what, deep, n, pseudo) => { const l = N.anim(what, null, deep, n, pseudo).map(objectOf); settle(); return l; };
fill(Element, {
  animate(keyframes, options = {}) {
    if (arguments.length === 0) throw new TypeError("Failed to execute 'animate' on 'Element': 1 argument required, but only 0 present.");
    const o = options !== null && typeof options === 'object' ? options : null;
    const tl = o && o.timeline !== undefined ? o.timeline : timeline;
    const a = new Animation(new KeyframeEffect(this, keyframes, options), tl);
    if (o?.id !== undefined) a.id = o.id;
    if (o?.rangeStart !== undefined) a.rangeStart = o.rangeStart;
    if (o?.rangeEnd !== undefined) a.rangeEnd = o.rangeEnd;
    a.play();
    return a;
  },
  getAnimations(options = {}) { return listed('of', !!options?.subtree, this, options?.pseudoElement === undefined ? null : pseudoOf(options.pseudoElement)); },
});
for (const c of [Document, ShadowRoot]) extend(c.prototype, { getAnimations() { return listed('all', true, this); } });
extend(Document.prototype, { get timeline() { let t = timelines.get(this); if (!t) timelines.set(this, t = this.defaultView ? new DocumentTimeline() : new DocumentTimeline({}, PRIVATE)); return t; } });
}

