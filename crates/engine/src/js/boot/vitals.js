(function (N, global, T) {
'use strict';
// Entries that tell how a page does. `vitals.rs` takes the notes that these
// are made of. `T` has what the other parts share.
const { Object, Map, TypeError, WeakMap, secret, SECRET, expose, call, need } = T;
const { PerformanceEntry } = T.timing;
const kept = new WeakMap(), data = (o) => { const d = kept.get(o); if (!d) throw new TypeError('Illegal invocation'); return d; };
const frozen = (l) => Object.freeze(l), json = (v) => Array.isArray(v) ? v.map((x) => typeof x.toJSON === 'function' ? x.toJSON() : x) : v;
const { Array } = T;
/** Nodes that have left the page are not told of. */
const present = (n) => n && n.isConnected && n.ownerDocument.defaultView ? n : null;
const rect = ([x, y, w, h]) => new global.DOMRectReadOnly(x, y, w, h);

/** A class of entries with some members. Those that are nodes or windows do
 * not go to JSON. */
function kind(name, keys, hidden = []) {
  const cls = { [name]: class extends PerformanceEntry {
    constructor(...k) { super(...k); kept.set(this, k[2]); }
    toJSON() { const o = super.toJSON(); for (const k of keys) if (!hidden.includes(k)) o[k] = json(this[k]); return o; }
  } }[name];
  for (const k of keys) {
    const get = hidden.includes(k) ? { get [k]() { return present(data(this)[k]); } } : { get [k]() { return data(this)[k]; } };
    Object.defineProperty(cls.prototype, k, { ...Object.getOwnPropertyDescriptor(get, k), enumerable: true });
  }
  expose(name, cls);
  return (entryType, name, startTime, duration, more) => new cls(SECRET, { name, entryType, startTime, duration }, more);
}
const paint = kind('PerformancePaintTiming', ['paintTime', 'presentationTime', 'renderTime']);
const largest = kind('LargestContentfulPaint', ['loadTime', 'size', 'id', 'url', 'element', 'paintTime', 'presentationTime', 'renderTime'], ['element']);
const element = kind('PerformanceElementTiming', ['loadTime', 'intersectionRect', 'identifier', 'naturalWidth', 'naturalHeight', 'id', 'element', 'url', 'paintTime', 'presentationTime', 'renderTime'], ['element']);
const shift = kind('LayoutShift', ['value', 'hadRecentInput', 'lastInputTime', 'sources']);
const event = kind('PerformanceEventTiming', ['processingStart', 'processingEnd', 'cancelable', 'target', 'targetSelector', 'interactionId'], ['target']);
const longTask = kind('PerformanceLongTaskTiming', ['attribution']);
const task = kind('TaskAttributionTiming', ['containerType', 'containerSrc', 'containerId', 'containerName']);
const longFrame = kind('PerformanceLongAnimationFrameTiming', ['renderStart', 'styleAndLayoutStart', 'firstUIEventTimestamp', 'blockingDuration', 'styleDuration', 'layoutDuration', 'paintTime', 'presentationTime', 'scripts']);
const script = kind('PerformanceScriptTiming', ['invokerType', 'invoker', 'executionStart', 'sourceURL', 'sourceFunctionName', 'sourceCharPosition', 'sourceLine', 'sourceColumn', 'pauseDuration', 'forcedStyleAndLayoutDuration', 'forcedStyleDuration', 'forcedLayoutDuration', 'window', 'windowAttribution']);
Object.defineProperty(global.PerformanceScriptTiming.prototype, 'toJSON', { writable: true, enumerable: true, configurable: true, value: (() => {
  const { toJSON } = global.PerformanceScriptTiming.prototype;
  return { toJSON() { const o = call(toJSON, this); delete o.window; return o; } }.toJSON;
})() });
const visibility = kind('VisibilityStateEntry', []);

class LayoutShiftAttribution {
  constructor(key = 0, d) { secret(key); kept.set(this, d); }
  get node() { return present(data(this).node); }
  get previousRect() { return data(this).previousRect; }
  get currentRect() { return data(this).currentRect; }
  toJSON() { return { previousRect: this.previousRect.toJSON(), currentRect: this.currentRect.toJSON() }; }
}
expose('LayoutShiftAttribution', LayoutShiftAttribution);

const makers = [
  (name, start, took, paintTime, renderTime) => paint('paint', name, start, took, { paintTime, presentationTime: renderTime, renderTime }),
  (name, start, took, loadTime, size, id, url, element, paintTime, renderTime) => largest('largest-contentful-paint', name, start, took, { loadTime, size, id, url, element, paintTime, presentationTime: renderTime, renderTime }),
  (name, start, took, loadTime, r, identifier, naturalWidth, naturalHeight, id, node, url, paintTime, renderTime) =>
    element('element', name, start, took, { loadTime, intersectionRect: rect(r), identifier, naturalWidth, naturalHeight, id, element: node, url, paintTime, presentationTime: renderTime, renderTime }),
  (name, start, took, value, hadRecentInput, lastInputTime, sources) => shift('layout-shift', name, start, took, { value, hadRecentInput, lastInputTime,
    sources: frozen(sources.map(([node, a, b]) => new LayoutShiftAttribution(SECRET, { node, previousRect: rect(a), currentRect: rect(b) }))) }),
  (...a) => input('event', ...a),
  (...a) => input('first-input', ...a),
  (name, start, took) => longTask('longtask', name, start, took, { attribution: frozen([task('taskattribution', 'unknown', 0, 0, { containerType: 'window', containerSrc: '', containerId: '', containerName: '' })]) }),
  (start, took, renderStart, styleAndLayoutStart, firstUIEventTimestamp, blockingDuration, paintTime, scripts, styleDuration, layoutDuration) => longFrame('long-animation-frame', 'long-animation-frame', start, took, {
    renderStart, styleAndLayoutStart, firstUIEventTimestamp, blockingDuration, styleDuration, layoutDuration, paintTime, presentationTime: paintTime && paintTime + 0.1,
    scripts: frozen(scripts.map(([from, took, invokerType, invoker, sourceURL, sourceFunctionName, sourceCharPosition, sourceLine, sourceColumn, style, layout]) => script('script', 'script', from, took, {
      invokerType, invoker, executionStart: from, sourceURL, sourceFunctionName, sourceCharPosition, sourceLine, sourceColumn, pauseDuration: 0,
      forcedStyleAndLayoutDuration: style + layout, forcedStyleDuration: style, forcedLayoutDuration: layout, window: global, windowAttribution: 'self',
    }))),
  }),
];
const input = (type, name, start, took, processingStart, processingEnd, cancelable, target, targetSelector, interactionId) =>
  event(type, name, start, took, { processingStart, processingEnd, cancelable, target, targetSelector, interactionId });

const counts = new Map(), fresh = () => { for (const [k, n] of N.eventCounts()) counts.set(k, n); return counts; };
/** An iterator that knows the newest numbers at each step. */
const steps = Object.getPrototypeOf(new Map().entries()), walk = (it) => Object.create(steps, { next: { value: () => { fresh(); return it.next(); } } });
class EventCounts {
  constructor(key = 0) { secret(key); kept.set(this, counts); }
  get size() { return data(this) && fresh().size; }
  entries() { return data(this) && walk(fresh().entries()); }
  forEach(callback, thisArg = undefined) { data(this); need(arguments, 1, 'forEach', 'EventCounts'); fresh().forEach((v, k) => call(callback, thisArg, v, k, this)); }
  get(key) { data(this); need(arguments, 1, 'get', 'EventCounts'); return fresh().get(`${key}`); }
  has(key) { data(this); need(arguments, 1, 'has', 'EventCounts'); return fresh().has(`${key}`); }
  keys() { return data(this) && walk(fresh().keys()); }
  values() { return data(this) && walk(fresh().values()); }
}
expose('EventCounts', EventCounts);
Object.defineProperty(EventCounts.prototype, T.Symbol.iterator, { value: EventCounts.prototype.entries, writable: true, configurable: true });

return { make: ([i, ...note]) => makers[i](...note), eventCounts: new EventCounts(SECRET), visible: () => visibility('visibility-state', 'visible', 0, 0, {}) };
})
