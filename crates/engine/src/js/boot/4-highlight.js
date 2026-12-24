
class FragmentDirective { constructor(key = 0) { secret(key); } }
expose('FragmentDirective', FragmentDirective);
const fragmentDirectives = new WeakMap();
extend(Document.prototype, { get fragmentDirective() { if (this.nodeType !== 9) throw new TypeError('Illegal invocation'); let d = fragmentDirectives.get(this); if (!d) fragmentDirectives.set(this, d = new FragmentDirective(SECRET)); return d; } });

// ---- highlights that pages make ------------------------------------------

// Other windows of the same origin can use what is made here.
const highlightData = (N.shared().highlights ??= new WeakMap());
const highlightOf = (x) => { const d = highlightData.get(x); if (!d) throw new TypeError('Illegal invocation'); return d; };
const SetOf = {}, MapOf = {};
for (const [to, from] of [[SetOf, Set.prototype], [MapOf, Map.prototype]])
  for (const k of ['add', 'get', 'set', 'has', 'delete', 'clear', 'values', 'keys', 'entries', 'forEach'])
    if (from[k]) { const f = from[k]; to[k] = (o, ...a) => Reflect.apply(f, o, a); }
const sizes = [Set, Map].map((c) => Object.getOwnPropertyDescriptor(c.prototype, 'size').get);
const setSize = (s) => Reflect.apply(sizes[0], s, []), mapSize = (m) => Reflect.apply(sizes[1], m, []);
const entriesOf = (o, forEach) => { const l = []; forEach(o, (v, k) => { l[l.length] = [k, v]; }); return l; };
const isRange = (x) => x instanceof global.AbstractRange || N.isRange(x);
const checkRange = (x, name) => { if (!isRange(x)) throw new TypeError(`Failed to execute '${name}' on 'Highlight': parameter 1 is not of type 'AbstractRange'.`); };
/** Something about a highlight changed that those who show it want to know. */
const highlightChanged = (d) => { for (const [f] of entriesOf(d.watchers, SetOf.forEach)) f(); };

const HIGHLIGHT_TYPES = ['highlight', 'spelling-error', 'grammar-error'];
class Highlight {
  constructor(...ranges) {
    for (let i = 0; i < ranges.length; i++) if (!isRange(ranges[i])) throw new TypeError(`Failed to construct 'Highlight': parameter ${i + 1} is not of type 'AbstractRange'.`);
    const d = { ranges: new Set(), priority: 0, type: 'highlight', watchers: new Set() };
    for (let i = 0; i < ranges.length; i++) SetOf.add(d.ranges, ranges[i]);
    highlightData.set(this, d);
  }
  get priority() { return highlightOf(this).priority; }
  set priority(v) { const d = highlightOf(this); d.priority = Number(v) | 0; highlightChanged(d); }
  get type() { return highlightOf(this).type; }
  set type(v) { const d = highlightOf(this); v = `${v}`; if (HIGHLIGHT_TYPES.includes(v)) { d.type = v; highlightChanged(d); } }
  get size() { return setSize(highlightOf(this).ranges); }
  add(value) { const d = highlightOf(this); need(arguments, 1, 'add', 'Highlight'); checkRange(value, 'add'); SetOf.add(d.ranges, value); highlightChanged(d); return this; }
  clear() { const d = highlightOf(this); SetOf.clear(d.ranges); highlightChanged(d); }
  delete(value) { const d = highlightOf(this); need(arguments, 1, 'delete', 'Highlight'); checkRange(value, 'delete'); const had = SetOf.delete(d.ranges, value); if (had) highlightChanged(d); return had; }
  has(value) { const d = highlightOf(this); need(arguments, 1, 'has', 'Highlight'); checkRange(value, 'has'); return SetOf.has(d.ranges, value); }
  entries() { return SetOf.entries(highlightOf(this).ranges); }
  forEach(callback, self = undefined) {
    const d = highlightOf(this);
    need(arguments, 1, 'forEach', 'Highlight');
    if (!callable(callback)) throw new TypeError("Failed to execute 'forEach' on 'Highlight': parameter 1 is not of type 'Function'.");
    SetOf.forEach(d.ranges, (v) => Reflect.apply(callback, self, [v, v, this]));
  }
  values() { return SetOf.values(highlightOf(this).ranges); }
}
expose('Highlight', Highlight);
extend(Highlight.prototype, { keys() { return this.values(); } });
Object.defineProperty(Highlight.prototype, Symbol.iterator, { value: Highlight.prototype.values, writable: true, configurable: true });

const registryMap = new Map();
let registryStale = false;
/** The names with their highlights, the topmost first. */
const stacked = () => entriesOf(registryMap, MapOf.forEach).map(([name, h], i) => [name, h, highlightOf(h), i]).sort((a, b) => b[2].priority - a[2].priority || b[3] - a[3]);
const rangesOf = (d) => entriesOf(d.ranges, SetOf.forEach).map((e) => e[1]);
const registryChanged = () => {
  if (registryStale) return;
  registryStale = true;
  queueMicrotask(() => {
    registryStale = false;
    N.setHighlights(stacked().reverse().map(([name, , d]) => [name, ...rangesOf(d)]));
  });
};
/** Watches a highlight for as long as it has a name here. */
const watchHighlight = (h) => {
  const d = highlightOf(h), used = entriesOf(registryMap, MapOf.forEach).some((e) => e[1] === h);
  if (used) SetOf.add(d.watchers, registryChanged); else SetOf.delete(d.watchers, registryChanged);
};
const isRegistry = (x) => { if (x !== highlights) throw new TypeError('Illegal invocation'); };
const isHighlight = (x, n) => { if (!highlightData.has(x)) throw new TypeError(`Failed to execute 'set' on 'HighlightRegistry': parameter ${n} is not of type 'Highlight'.`); };
class HighlightRegistry {
  constructor(key = 0) { secret(key); }
  get size() { isRegistry(this); return mapSize(registryMap); }
  clear() {
    isRegistry(this);
    const old = entriesOf(registryMap, MapOf.forEach);
    MapOf.clear(registryMap);
    for (const [, h] of old) watchHighlight(h);
    registryChanged();
  }
  delete(key) {
    isRegistry(this);
    need(arguments, 1, 'delete', 'HighlightRegistry');
    key = `${key}`;
    const h = MapOf.get(registryMap, key);
    if (!MapOf.delete(registryMap, key)) return false;
    watchHighlight(h);
    registryChanged();
    return true;
  }
  entries() { isRegistry(this); return MapOf.entries(registryMap); }
  forEach(callback, self = undefined) {
    isRegistry(this);
    need(arguments, 1, 'forEach', 'HighlightRegistry');
    if (!callable(callback)) throw new TypeError("Failed to execute 'forEach' on 'HighlightRegistry': parameter 1 is not of type 'Function'.");
    MapOf.forEach(registryMap, (v, k) => Reflect.apply(callback, self, [v, k, this]));
  }
  get(key) { isRegistry(this); need(arguments, 1, 'get', 'HighlightRegistry'); return MapOf.get(registryMap, `${key}`); }
  has(key) { isRegistry(this); need(arguments, 1, 'has', 'HighlightRegistry'); return MapOf.has(registryMap, `${key}`); }
  keys() { isRegistry(this); return MapOf.keys(registryMap); }
  set(key, value) {
    isRegistry(this);
    need(arguments, 2, 'set', 'HighlightRegistry');
    key = `${key}`;
    isHighlight(value, 2);
    const old = MapOf.get(registryMap, key);
    MapOf.set(registryMap, key, value);
    if (old) watchHighlight(old);
    watchHighlight(value);
    registryChanged();
    return this;
  }
  values() { isRegistry(this); return MapOf.values(registryMap); }
  highlightsFromPoint(x, y, options = {}) {
    isRegistry(this);
    need(arguments, 2, 'highlightsFromPoint', 'HighlightRegistry');
    const failed = "Failed to execute 'highlightsFromPoint' on 'HighlightRegistry': ";
    [x, y] = [Number(x), Number(y)];
    if (!isFinite(x) || !isFinite(y)) throw new TypeError(`${failed}The provided float value is non-finite.`);
    if (options !== undefined && options !== null && typeof options !== 'object' && !callable(options)) throw new TypeError(`${failed}The provided value is not of type 'HighlightsFromPointOptions'.`);
    const given = options?.shadowRoots, roots = given === undefined ? [] : sequence(given);
    for (const r of roots) if (!(r instanceof ShadowRoot)) throw new TypeError(`${failed}Failed to convert value to 'ShadowRoot'.`);
    const out = [];
    if (x < 0 || y < 0 || !mapSize(registryMap)) return out;
    for (const [, highlight, d] of stacked()) {
      const ranges = rangesOf(d).filter((r) => { const root = r.startContainer.getRootNode(); return (!(root instanceof ShadowRoot) || roots.includes(root)) && N.rangeCovers(r, x, y); });
      if (ranges.length) out.push({ highlight, ranges });
    }
    return out;
  }
}
expose('HighlightRegistry', HighlightRegistry);
Object.defineProperty(HighlightRegistry.prototype, Symbol.iterator, { value: HighlightRegistry.prototype.entries, writable: true, configurable: true });
const highlights = new HighlightRegistry(SECRET);
extend(CSS, { get highlights() { return highlights; } });
