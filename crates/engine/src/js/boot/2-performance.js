
// ---- performance ---------------------------------------------------------

const timeOrigin = Date.now() - N.now();
/** Entries by type, in the order of their start. */
const entries = { mark: [], measure: [], navigation: [], resource: [] };
/** The types that `vitals.rs` takes notes of, by number, and those that only
 * observers get. */
const VITALS = ['paint', 'largest-contentful-paint', 'element', 'layout-shift', 'event', 'first-input', 'longtask', 'long-animation-frame'];
const UNLISTED = ['largest-contentful-paint', 'element', 'layout-shift', 'event', 'longtask'];
const VITAL_LIMIT = 150, SLOW_EVENT = 104;
const perfObservers = new Set();
const documentNumber = 1 + Math.floor(Math.random() * 1e6);
let newestEntry = 0;
const isWindow = () => typeof document !== 'undefined' && global.document === document;
const inOrder = (l) => l.sort((a, b) => a.startTime - b.startTime);
const byName = (l, n, t) => l.filter((e) => e.name === n && (t === undefined || e.entryType === t));
class PerformanceEntry {
  #e;
  constructor(...k) { secret(k[0]); this.#e = k[1]; }
  get name() { return this.#e.name; }
  get entryType() { return this.#e.entryType; }
  get startTime() { return this.#e.startTime; }
  get duration() { return typeof this.#e.duration === 'function' ? this.#e.duration() : this.#e.duration; }
  get navigationId() { return this.#e.id ??= isWindow() ? documentNumber : 0; }
  toJSON() { this.#e; return { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration, navigationId: this.navigationId }; }
}
expose('PerformanceEntry', PerformanceEntry);

// What the times of a navigation are called, in their order.
const EVENTS = ['unloadEventStart', 'unloadEventEnd', 'domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd'];
const OLD_TIMES = ['navigationStart', 'unloadEventStart', 'unloadEventEnd', 'redirectStart', 'redirectEnd', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'secureConnectionStart', 'requestStart', 'responseStart', 'responseEnd', 'domLoading', 'domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd'];

/** Calls a function of the page, and has a note taken if that takes long. */
const timedCall = (name, f, self, ...args) => {
  const start = N.callsBack();
  try { return call(f, self, ...args); } finally { if (start >= 0) N.calledBack(start, name, f); }
};

const markOptions = (o, what) => {
  if (o === undefined || o === null) return {};
  if (typeof o !== 'object' && !callable(o)) throw new TypeError(`${what}: The provided value is not of type 'PerformanceMarkOptions'.`);
  return o;
};
const finite = (v, what) => { v = +v; if (!Number.isFinite(v)) throw new TypeError(`${what}: The provided double value is non-finite.`); return v; };
class PerformanceMark extends PerformanceEntry {
  #detail;
  constructor(markName, options = {}) {
    const what = "Failed to construct 'PerformanceMark'";
    need(arguments, 1, 'constructor', 'PerformanceMark');
    markName = `${markName}`;
    const { detail, startTime } = markOptions(options, what);
    if (isWindow() && OLD_TIMES.includes(markName)) throw error('SyntaxError', `${what}: '${markName}' is part of the PerformanceTiming interface, and cannot be used as a mark name.`);
    const start = startTime === undefined ? N.now() : finite(startTime, what);
    if (start < 0) throw new TypeError(`${what}: '${markName}' cannot have a negative start time.`);
    super(SECRET, { name: markName, entryType: 'mark', startTime: start, duration: 0 });
    this.#detail = detail === undefined || detail === null ? null : clone(detail);
  }
  get detail() { return this.#detail; }
  toJSON() { return { ...super.toJSON(), detail: this.#detail }; }
}
expose('PerformanceMark', PerformanceMark);
class PerformanceMeasure extends PerformanceEntry {
  #detail;
  constructor(...k) { super(...k); this.#detail = k[2]; }
  get detail() { return this.#detail; }
  toJSON() { return { ...super.toJSON(), detail: this.#detail }; }
}
expose('PerformanceMeasure', PerformanceMeasure);

// ---- resources and the navigation

const RESOURCE = ['initiatorType', 'nextHopProtocol', 'deliveryType', 'workerStart', 'redirectStart', 'redirectEnd', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'secureConnectionStart', 'requestStart', 'finalResponseHeadersStart', 'firstInterimResponseStart', 'responseStart', 'responseEnd', 'transferSize', 'encodedBodySize', 'decodedBodySize', 'responseStatus', 'renderBlockingStatus', 'contentType', 'contentEncoding', 'serverTiming'];
const resources = new WeakMap();
const resourceOf = (e) => { const d = resources.get(e); if (!d) throw new TypeError('Illegal invocation'); return typeof d === 'function' ? d() : d; };
const reads = (cls, names) => { for (const k of names) Object.defineProperty(cls.prototype, k, { ...Object.getOwnPropertyDescriptor({ get [k]() { return resourceOf(this)[k]; } }, k), enumerable: true }); };
class PerformanceServerTiming {
  #m;
  constructor(...k) { secret(k[0]); this.#m = k[1]; }
  get name() { return this.#m.name; }
  get duration() { return this.#m.duration; }
  get description() { return this.#m.description; }
  toJSON() { return { ...this.#m }; }
}
expose('PerformanceServerTiming', PerformanceServerTiming);
/** Reads a `Server-Timing` header. */
const serverTimings = (text) => {
  const out = [], TOKEN = /[!#$%&'*+\-.^_`|~\w]+/y;
  let i = 0;
  const space = () => { while (text[i] === ' ' || text[i] === '\t') i++; };
  const token = () => { TOKEN.lastIndex = i; const m = TOKEN.exec(text); if (!m) return null; i += m[0].length; return m[0]; };
  const quoted = () => {
    let s = '';
    for (i++; i < text.length && text[i] !== '"'; i++) { if (text[i] === '\\') i++; s += text[i] ?? ''; }
    const closed = text[i] === '"';
    i++;
    return closed ? s : '';
  };
  while (i < text.length) {
    space();
    if (text[i] === ',') { i++; continue; }
    const name = token();
    if (name === null) break;
    const m = { name, duration: 0, description: '' }, seen = new Set();
    for (;;) {
      space();
      if (text[i] !== ';') break;
      i++; space();
      const key = token()?.toLowerCase();
      if (key === undefined) continue;
      space();
      let value = '';
      if (text[i] === '=') { i++; space(); value = text[i] === '"' ? quoted() : token() ?? ''; }
      while (i < text.length && text[i] !== ',' && text[i] !== ';') i++;
      if (seen.has(key)) continue;
      seen.add(key);
      if (key === 'dur') { const n = parseFloat(value); m.duration = Number.isFinite(n) ? n : 0; } else if (key === 'desc') m.description = value;
    }
    out.push(new PerformanceServerTiming(SECRET, m));
    while (i < text.length && text[i] !== ',') i++;
    i++;
  }
  return Object.freeze(out);
};
class PerformanceResourceTiming extends PerformanceEntry { toJSON() { const o = super.toJSON(); for (const k of RESOURCE) o[k] = this[k]; o.serverTiming = o.serverTiming.map((t) => t.toJSON()); return o; } }
reads(PerformanceResourceTiming, RESOURCE);
class PerformanceNavigationTiming extends PerformanceResourceTiming {
  toJSON() { const o = super.toJSON(); for (const k of NAVIGATION) o[k] = this[k]; return o; }
}
const NAVIGATION = [...EVENTS, 'type', 'redirectCount', 'activationStart', 'criticalCHRestart', 'notRestoredReasons'];
reads(PerformanceNavigationTiming, NAVIGATION);
expose('PerformanceResourceTiming', PerformanceResourceTiming);
expose('PerformanceNavigationTiming', PerformanceNavigationTiming);

const allowsTiming = (text, who) => text.split(',').some((x) => { x = x.trim(); return x === '*' || x === who; });
const HOPS = 16;
/** Whether all addresses that a request went through let a page look. */
const isOpen = (list, self) => {
  let same = true, before = null, tainted = false, open = true;
  for (const t of list) for (let i = HOPS; i < t.length; i += 2) {
    const [o, allowed] = [t[i], t[i + 1]];
    if (!same && o !== before) tainted = true;
    if (o !== self) same = false;
    if (!same && !allowsTiming(allowed, tainted ? 'null' : self)) open = false;
    before = o;
  }
  return [open, same];
};
const TIMES = ['redirectStart', 'redirectEnd', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'secureConnectionStart', 'requestStart', 'responseStart', 'finalResponseHeadersStart', 'transferSize', 'encodedBodySize', 'decodedBodySize'];
/** What an entry tells about a request. `list` has what `N.timing` tells
 * about each of its parts, or is null if it failed. */
const describeRequest = (list, start, end, cors, same, open) => {
  const r = { workerStart: 0, firstInterimResponseStart: 0, serverTiming: Object.freeze([]), deliveryType: '', nextHopProtocol: '', contentType: '', contentEncoding: '', responseStatus: 0 };
  for (const k of TIMES) r[k] = 0;
  const last = list?.at(-1);
  if (last) {
    [start, end] = [list[0][0], last[7]];
    if (same || cors) {
      [r.encodedBodySize, r.decodedBodySize, r.responseStatus] = [last[8], last[9], last[11]];
      r.contentType = last[12].split(';')[0].trim().toLowerCase();
      const coding = last[14].trim().toLowerCase();
      r.contentEncoding = !coding || ['gzip', 'br', 'zstd', 'deflate', 'dcb', 'dcz', 'identity'].includes(coding) ? coding : coding.includes(',') ? 'multiple' : 'unknown';
    }
  }
  r.fetchStart = start; r.responseEnd = end;
  if (last && open) {
    [, r.fetchStart, r.connectStart, r.connectEnd, r.secureConnectionStart, r.requestStart, r.responseStart] = last;
    r.domainLookupStart = r.domainLookupEnd = r.connectStart;
    // An address with TLS has a time for that, even if it was before.
    if (!r.secureConnectionStart && last[HOPS + 2 * ((last.length - HOPS) / 2 - 1)].startsWith('https:')) r.secureConnectionStart = r.connectStart;
    r.finalResponseHeadersStart = r.responseStart;
    r.nextHopProtocol = last[13];
    r.deliveryType = last[10] ? 'cache' : '';
    r.transferSize = last[10] ? 0 : r.encodedBodySize + 300;
    r.serverTiming = serverTimings(last[15]);
    if (list.length > 1 || last.length > HOPS + 2) [r.redirectStart, r.redirectEnd] = [start, r.fetchStart];
  }
  return [r, start, end];
};

// Resources go to a list with a limit, and wait in another one while it is
// full and the page is told.
let resourceLimit = 250, resourcesFull = false, waitingResources = [];
const dropped = {};
const drainResources = () => {
  while (waitingResources.length) {
    const before = waitingResources.length;
    if (entries.resource.length >= resourceLimit) N.fire(performance, new Event('resourcetimingbufferfull'));
    while (waitingResources.length && entries.resource.length < resourceLimit) entries.resource.push(waitingResources.shift());
    if (before <= waitingResources.length) { dropped.resource = (dropped.resource ?? 0) + waitingResources.length; waitingResources = []; break; }
  }
  resourcesFull = false;
};
const recordResource = (name, initiatorType, cors, list, start, end, blocking = false) => {
  let r, open = false, same = false;
  if (list?.length) {
    if (list.at(-1).length <= HOPS) return;
    [open, same] = isOpen(list, origin());
  } else list = null;
  [r, start, end] = describeRequest(list, start, end, cors, same, open);
  r.initiatorType = initiatorType;
  r.renderBlockingStatus = blocking ? 'blocking' : 'non-blocking';
  const e = new PerformanceResourceTiming(SECRET, { name: name.split('#')[0], entryType: 'resource', startTime: start, duration: end - start });
  resources.set(e, r);
  for (const o of perfObservers) perfQueue(o, e);
  if (!resourcesFull && entries.resource.length < resourceLimit) entries.resource.push(e);
  else {
    if (!resourcesFull) { resourcesFull = true; setTimeout(drainResources); }
    waitingResources.push(e);
  }
};
register('loaded', (name, initiator, cors, start, end, t, blocking) => recordResource(name, initiator, cors, t && [t], start, end, blocking));

let navigationNumbers = null;
const describeNavigation = () => {
  const [marks, kind, unload, t] = N.navTiming();
  if (navigationNumbers === null) {
    const self = origin(), list = t && t.length > HOPS ? [t] : null;
    // Whether other sites on the way let this one know of them.
    let open = true;
    const last = list ? t.at(-2) : self;
    if (list) for (let i = HOPS; i < t.length - 2; i += 2) if (t[i] !== last && !allowsTiming(t[i + 1], last)) open = false;
    const [r] = describeRequest(list, 0, list ? t[7] : 0, true, true, true);
    if (!open) r.redirectStart = r.redirectEnd = 0;
    navigationNumbers = {
      ...r, initiatorType: 'navigation', renderBlockingStatus: 'non-blocking', type: kind, activationStart: 0, criticalCHRestart: 0, notRestoredReasons: null,
      redirectCount: list && open ? (t.length - HOPS) / 2 - 1 : 0, unloadEventStart: open && unload?.[0] || 0, unloadEventEnd: open && unload?.[1] || 0,
    };
  }
  for (let i = 2; i < EVENTS.length; i++) navigationNumbers[EVENTS[i]] = marks[i - 2];
  navigationNumbers.domLoading = marks[6];
  return navigationNumbers;
};
if (N.navTiming()) {
  const e = new PerformanceNavigationTiming(SECRET, { name: N.pageUrl().split('#')[0], entryType: 'navigation', startTime: 0, duration: () => describeNavigation().loadEventEnd });
  resources.set(e, describeNavigation);
  entries.navigation.push(e);
}
register('pageLoaded', () => { for (const o of perfObservers) perfQueue(o, entries.navigation[0]); });

// ---- observers

const record = (e) => {
  entries[e.entryType].push(e);
  for (const o of perfObservers) perfQueue(o, e);
  return e;
};
class PerformanceObserverEntryList {
  #l;
  constructor(...k) { secret(k[0]); this.#l = k[1]; }
  getEntries() { return [...this.#l]; }
  getEntriesByType(type) { need(arguments, 1, 'getEntriesByType', 'PerformanceObserverEntryList'); type = `${type}`; return this.#l.filter((e) => e.entryType === type); }
  getEntriesByName(name, type = undefined) { need(arguments, 1, 'getEntriesByName', 'PerformanceObserverEntryList'); return byName(this.#l, `${name}`, type === undefined ? type : `${type}`); }
}
expose('PerformanceObserverEntryList', PerformanceObserverEntryList);
let perfQueue, observersDue = false;
const tellObservers = () => {
  observersDue = false;
  for (const o of [...perfObservers]) o();
};
/** Makes entries of what has been noted since the last time. */
const takeVitals = () => {
  if (!isWindow()) return;
  if (!entries.paint) {
    for (const t of VITALS) entries[t] = [];
    entries['visibility-state'] = [vitalsPart().visible()];
  }
  for (const note of N.vitals()) {
    const e = vitalsPart().make(note), l = entries[e.entryType];
    if (l.length < VITAL_LIMIT && (e.entryType !== 'event' || e.duration >= SLOW_EVENT)) l.push(e);
    for (const o of perfObservers) perfQueue(o, e);
  }
};
register('vitals', takeVitals);
const wantVitals = () => {
  if (!isWindow()) return;
  let wanted = 0, least = SLOW_EVENT;
  for (const o of perfObservers) { for (const [i, t] of VITALS.entries()) if (o.wants(t)) wanted |= 1 << i; if (o.wants('event')) least = Math.min(least, o.least()); }
  N.wantVitals(wanted, least);
};
const droppedOf = (t) => (dropped[t] ?? 0) + (isWindow() && VITALS.includes(t) ? N.vitalsDropped(VITALS.indexOf(t)) : 0);
const SUPPORTED_ENTRIES = Object.freeze(isWindow() ? [...VITALS, 'mark', 'measure', 'navigation', 'resource', 'visibility-state'].sort() : ['mark', 'measure', 'resource']);
class PerformanceObserver {
  #f; #kind = null; #types = new Set(); #queue = []; #new = false; #tell; #least = SLOW_EVENT;
  static {
    // An observer stands in the list as the function that tells it.
    perfQueue = (o, e) => { if (o.wants(e.entryType) && (e.entryType !== 'event' || e.duration >= o.least())) { o.add(e); if (!observersDue) { observersDue = true; setTimeout(tellObservers); } } };
  }
  constructor(callback) {
    need(arguments, 1, 'constructor', 'PerformanceObserver');
    if (!callable(callback)) throw new TypeError("Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.");
    this.#f = callback;
    this.#tell = () => {
      const l = this.takeRecords();
      if (!l.length) return;
      const options = {};
      if (this.#new) { this.#new = false; options.droppedEntriesCount = [...this.#types].reduce((n, t) => n + droppedOf(t), 0); }
      timedCall('PerformanceObserverCallback', this.#f, this, new PerformanceObserverEntryList(SECRET, inOrder(l)), this, options);
    };
    this.#tell.least = () => this.#least;
    this.#tell.wants = (t) => this.#types.has(t);
    this.#tell.add = (e) => { this.#queue.push(e); };
  }
  static get supportedEntryTypes() { return SUPPORTED_ENTRIES; }
  observe(options = {}) {
    const what = "Failed to execute 'observe' on 'PerformanceObserver'";
    options ??= {};
    if (typeof options !== 'object' && !callable(options)) throw new TypeError(`${what}: The provided value is not of type 'PerformanceObserverInit'.`);
    const { buffered, durationThreshold, entryTypes, type } = options;
    if (entryTypes === undefined && type === undefined) throw new TypeError(`${what}: An observe() call must include either entryTypes or type arguments.`);
    if (entryTypes !== undefined && (type !== undefined || buffered !== undefined)) throw new TypeError(`${what}: An observe() call must not include both entryTypes and type arguments.`);
    const kind = type === undefined ? 'multiple' : 'single';
    if (this.#kind && this.#kind !== kind) throw error('InvalidModificationError', `${what}: This PerformanceObserver has performed observe({${kind === 'single' ? 'entryTypes' : 'type'}:...}), therefore it cannot perform observe({${kind === 'single' ? 'type' : 'entryTypes'}:...})`);
    this.#kind = kind;
    const types = (type === undefined ? sequence(entryTypes) : [type]).map((t) => `${t}`).filter((t) => SUPPORTED_ENTRIES.includes(t));
    if (!types.length) return N.log('warning', 'The entry types passed to observe() are not supported.');
    if (type === undefined) this.#types = new Set(types); else this.#types.add(types[0]);
    if (types.some((t) => VITALS.includes(t))) takeVitals();
    if (types.includes('event')) this.#least = Math.max(16, durationThreshold === undefined ? SLOW_EVENT : finite(durationThreshold, what));
    if (types.includes('visibility-state')) takeVitals();
    this.#new = true;
    perfObservers.add(this.#tell);
    wantVitals();
    if (buffered && type !== undefined) for (const e of entries[types[0]]) if (e.entryType !== 'navigation' || e.duration) perfQueue(this.#tell, e);
  }
  disconnect() { if (perfObservers.delete(this.#tell)) wantVitals(); this.#types = new Set(); this.#queue = []; this.#kind = null; }
  takeRecords() { return this.#queue.splice(0); }
}
expose('PerformanceObserver', PerformanceObserver);

// ---- the old interfaces, and the object itself

class PerformanceTiming { constructor(...k) { secret(k[0]); } toJSON() { const o = {}; for (const k of OLD_TIMES) o[k] = this[k]; return o; } }
for (const k of OLD_TIMES) Object.defineProperty(PerformanceTiming.prototype, k, { ...Object.getOwnPropertyDescriptor({ get [k]() { if (!(this instanceof PerformanceTiming)) throw new TypeError('Illegal invocation'); return oldTime(k); } }, k), enumerable: true });
const oldTime = (k) => {
  if (k === 'navigationStart') return Math.floor(timeOrigin);
  const v = describeNavigation()[k], always = ['fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'requestStart', 'responseStart', 'responseEnd', 'domLoading'];
  return v || always.includes(k) ? Math.floor(timeOrigin + v) : 0;
};
class PerformanceNavigation {
  constructor(...k) { secret(k[0]); }
  get type() { this.redirectCount; return { reload: 1, back_forward: 2 }[describeNavigation().type] ?? 0; }
  get redirectCount() { if (!(this instanceof PerformanceNavigation)) throw new TypeError('Illegal invocation'); return describeNavigation().redirectCount; }
  toJSON() { return { type: this.type, redirectCount: this.redirectCount }; }
}
constants(PerformanceNavigation, { TYPE_NAVIGATE: 0, TYPE_RELOAD: 1, TYPE_BACK_FORWARD: 2, TYPE_RESERVED: 255 });
if (isWindow()) { expose('PerformanceTiming', PerformanceTiming); expose('PerformanceNavigation', PerformanceNavigation); }
const oldTiming = new PerformanceTiming(SECRET), oldNavigation = new PerformanceNavigation(SECRET);

class Performance extends EventTarget {
  #own = true;
  constructor(...k) { secret(k[0]); super(); }
  now() { return this.#own && N.now(); }
  get timeOrigin() { return this.#own && timeOrigin; }
  get timing() { return this.#own && oldTiming; }
  get navigation() { return this.#own && oldNavigation; }
  get memory() { return this.#own && { jsHeapSizeLimit: 4294967296, totalJSHeapSize: 50000000, usedJSHeapSize: 30000000 }; }
  get eventCounts() { return this.#own && vitalsPart().eventCounts; }
  get interactionCount() { return this.#own && N.interactions(); }
  mark(markName, markOptions = {}) { this.#own; need(arguments, 1, 'mark', 'Performance'); return record(new PerformanceMark(markName, markOptions)); }
  measure(measureName, startOrMeasureOptions = {}, endMark = undefined) {
    this.#own;
    need(arguments, 1, 'measure', 'Performance');
    const what = "Failed to execute 'measure' on 'Performance'", o = startOrMeasureOptions;
    measureName = `${measureName}`;
    let start, end, duration, detail = null;
    const given = o !== null && (typeof o === 'object' || callable(o));
    if (given) {
      ({ detail = null, duration, end, start } = o);
      if (start !== undefined || end !== undefined || duration !== undefined || detail !== null) {
        if (endMark !== undefined) throw new TypeError(`${what}: If a non-empty PerformanceMeasureOptions object was passed, |end_mark| must not be passed.`);
        if (start === undefined && end === undefined) throw new TypeError(`${what}: If a non-empty PerformanceMeasureOptions object was passed, at least one of its 'start' or 'end' properties must be present.`);
        if (start !== undefined && end !== undefined && duration !== undefined) throw new TypeError(`${what}: If a non-empty PerformanceMeasureOptions object was passed, it must not have all of its 'start', 'duration', and 'end' properties defined`);
      }
    } else if (o !== undefined && o !== null) start = `${o}`;
    if (endMark !== undefined) end = `${endMark}`;
    const at = (x) => {
      if (typeof x === 'number') { x = finite(x, what); if (x < 0) throw new TypeError(`${what}: '${measureName}' cannot have a negative time stamp.`); return x; }
      x = `${x}`;
      if (OLD_TIMES.includes(x)) {
        if (!isWindow()) throw new TypeError(`${what}: The mark '${x}' can only be used in a window.`);
        if (x === 'navigationStart') return 0;
        const v = describeNavigation()[x];
        if (!v) throw error('InvalidAccessError', `${what}: '${x}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information.`);
        return v;
      }
      const m = entries.mark.findLast((e) => e.name === x);
      if (!m) throw error('SyntaxError', `${what}: The mark '${x}' does not exist.`);
      return m.startTime;
    };
    if (duration !== undefined) duration = finite(duration, what);
    const to = end !== undefined ? at(end) : start !== undefined && duration !== undefined ? at(start) + duration : N.now();
    const from = start !== undefined ? at(start) : duration !== undefined && end !== undefined ? to - duration : 0;
    return record(new PerformanceMeasure(SECRET, { name: measureName, entryType: 'measure', startTime: from, duration: to - from }, detail === null ? null : clone(detail)));
  }
  clearMarks(markName = undefined) { this.#own; entries.mark = markName === undefined ? [] : entries.mark.filter((e) => e.name !== `${markName}`); }
  clearMeasures(measureName = undefined) { this.#own; entries.measure = measureName === undefined ? [] : entries.measure.filter((e) => e.name !== `${measureName}`); }
  clearResourceTimings() { this.#own; entries.resource = []; }
  setResourceTimingBufferSize(maxSize) { this.#own; need(arguments, 1, 'setResourceTimingBufferSize', 'Performance'); resourceLimit = maxSize >>> 0; }
  getEntries() { this.#own; takeVitals(); return inOrder(Object.keys(entries).filter((t) => !UNLISTED.includes(t)).flatMap((t) => entries[t])); }
  getEntriesByType(type) { this.#own; need(arguments, 1, 'getEntriesByType', 'Performance'); type = `${type}`; takeVitals(); if (UNLISTED.includes(type) && isWindow()) N.log('warning', `The entry type '${type}' is only for a PerformanceObserver.`); else if (SUPPORTED_ENTRIES.includes(type)) return inOrder(entries[type].slice()); return []; }
  getEntriesByName(name, type = undefined) { this.#own; need(arguments, 1, 'getEntriesByName', 'Performance'); return byName(this.getEntries(), `${name}`, type === undefined ? type : `${type}`); }
  toJSON() { const o = { timeOrigin: this.timeOrigin }; if (isWindow()) { o.timing = oldTiming.toJSON(); o.navigation = oldNavigation.toJSON(); } return o; }
}
N.handlers(Performance.prototype, ['resourcetimingbufferfull']);
expose('Performance', Performance);
const performance = new Performance(SECRET);
