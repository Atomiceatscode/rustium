(function (N, global, T) {
'use strict';
// View transitions (https://drafts.csswg.org/css-view-transitions-2/). The
// pictures and what shows them are made by `transition.rs`; this decides when.
const { Object, Set, Map, Array, Promise, String, TypeError, Symbol, Reflect, expose, error, need, secret, SECRET } = T;
const { document, setTimeout, clearTimeout, CSSRule } = global;

const later = () => { let ok, no; const promise = new Promise((a, b) => { ok = a; no = b; }); return { promise, ok, no }; };
/** What is known about each object. */
const about = new T.WeakMap();
const promiseOf = (t, k) => { const s = about.get(t); return s ? s[k].promise : Promise.reject(new TypeError('Illegal invocation')); };
const of = (t) => { const s = about.get(t); if (!s) throw new TypeError('Illegal invocation'); return s; };

class ViewTransitionTypeSet {
  #s = new Set(); #t;
  constructor(key = 0, t, list) { secret(key); this.#t = t; for (const v of list) this.#s.add(`${v}`); }
  #tell() { const s = about.get(this.#t); if (s && isOn(s)) N.anim('moveTypes', s.root, [...this.#s]); }
  get size() { return this.#s.size; }
  add(v) { this.#s.add(`${v}`); this.#tell(); return this; }
  delete(v) { const had = this.#s.delete(`${v}`); if (had) this.#tell(); return had; }
  has(v) { return this.#s.has(`${v}`); }
  clear() { this.#s.clear(); this.#tell(); }
  keys() { return this.#s.values(); } values() { return this.#s.values(); } entries() { return this.#s.entries(); }
  forEach(f, self = undefined) { this.#s.forEach((x) => Reflect.apply(f, self, [x, x, this])); }
}
Object.defineProperty(ViewTransitionTypeSet.prototype, Symbol.iterator, { value: ViewTransitionTypeSet.prototype.values, writable: true, configurable: true });
expose('ViewTransitionTypeSet', ViewTransitionTypeSet);

class ViewTransition {
  constructor(key = 0) { secret(key); }
  get updateCallbackDone() { return promiseOf(this, 'update'); }
  get ready() { return promiseOf(this, 'ready'); }
  get finished() { return promiseOf(this, 'finished'); }
  get types() { return of(this).types; }
  get transitionRoot() { return of(this).root ?? document.documentElement; }
  skipTransition() { const s = of(this); if (s.phase !== 'done') skip(s, error('AbortError', 'Transition was skipped')); }
  waitUntil(promise) {
    const s = of(this);
    need(arguments, 1, 'waitUntil', 'ViewTransition');
    s.waits++;
    const over = () => { s.waits--; if (isOn(s)) N.anim('moveOn', s.root); };
    Promise.resolve(promise).then(over, over);
  }
}
expose('ViewTransition', ViewTransition);

/** The transitions that go on, by their element. That of the page has none. */
const all = new Map(), queue = [];
const isOn = (s) => all.get(s.root) === s;

/** Runs the callbacks of transitions that never got as far as that. */
function flush() { for (const s of queue.splice(0)) update(s); }
function update(s) {
  if (s.called) return;
  s.called = true;
  if (s.phase !== 'done') s.phase = 'called';
  let p;
  try { p = s.callback ? Promise.resolve(Reflect.apply(s.callback, undefined, [])) : Promise.resolve(); } catch (e) { p = Promise.reject(e); }
  const timer = setTimeout(() => { if (s.phase !== 'done') skip(s, error('TimeoutError', 'Transition was aborted because of timeout in DOM update')); }, 4000);
  p.then(() => {
    clearTimeout(timer);
    s.update.ok();
    if (s.phase === 'done') s.finished.ok(); else activate(s);
  }, (e) => {
    clearTimeout(timer);
    s.update.no(e);
    if (s.phase === 'done') { s.finished.no(e); return; }
    skip(s, e);
    s.finished.no(e);
  });
}
const PROBLEMS = {
  duplicate: 'Transition was aborted because of invalid state: more than one element has the same view-transition-name',
  taken: 'Transition was aborted because of invalid state: an element takes part in another transition',
  size: 'Transition was aborted because the window has another size',
  box: 'Transition was aborted because of invalid state: the element cannot have layout containment',
  gone: 'Transition was aborted because of invalid state: an element is no longer shown',
};
const problem = (w) => error('InvalidStateError', PROBLEMS[w] ?? w);

function skip(s, reason) {
  const before = !s.called;
  s.phase = 'done';
  if (!N.isActive()) { s.called = s.settled = true; s.update.ok(); } else if (before) { queue.push(s); setTimeout(flush, 0); }
  if (isOn(s)) { all.delete(s.root); N.anim('moveEnd', s.root); }
  s.ready.no(reason);
  if (s.settled) s.finished.ok();
}
function activate(s) {
  s.settled = true;
  N.anim('moveRelease', s.root);
  const wrong = N.anim('moveShow', s.root);
  if (wrong) { skip(s, problem(wrong)); return; }
  s.phase = 'animating';
  s.ready.ok();
}
/** At the end of a frame. */
function step() { for (const s of [...all.values()]) stepOf(s); }
function stepOf(s) {
  if (!isOn(s)) return;
  if (s.phase === 'pending') {
    flush();
    if (!isOn(s)) return;
    const wrong = N.anim('moveHold', s.root);
    if (wrong) { skip(s, problem(wrong)); return; }
    s.phase = 'held';
    setTimeout(() => { if (s.phase !== 'done') { flush(); update(s); } }, 0);
    return;
  }
  if (s.phase === 'arrived') { activate(s); return; }
  if (s.phase !== 'animating') return;
  const wrong = N.anim('moveStep', s.root);
  if (typeof wrong === 'string') { skip(s, problem(wrong)); return; }
  if (wrong || s.waits > 0) return;
  s.phase = 'finishing';
  setTimeout(() => {
    if (!isOn(s)) return;
    s.phase = 'done';
    all.delete(s.root);
    N.anim('moveEnd', s.root);
    s.finished.ok();
  }, 0);
}
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'hidden') for (const s of [...all.values()]) skip(s, error('InvalidStateError', 'Transition was aborted because of invalid state: the page is hidden')); });

function make(callback, types, root = null) {
  const object = new ViewTransition(SECRET);
  const s = { object, callback, root, phase: 'pending', called: false, settled: false, waits: 0, update: later(), ready: later(), finished: later() };
  s.types = new ViewTransitionTypeSet(SECRET, object, types);
  about.set(object, s);
  return s;
}
function begin(s, types) {
  const before = all.get(s.root);
  if (before) skip(before, error('AbortError', 'Transition was skipped'));
  all.set(s.root, s);
  N.anim('moveStart', s.root, types);
}
function start(d, root, what, options) {
  let callback = null, types = [];
  if (typeof options === 'function') callback = options;
  else if (options !== undefined && options !== null) {
    if (typeof options !== 'object') throw new TypeError(`${what}: The provided value is not of type '(StartViewTransitionOptions or ViewTransitionUpdateCallback)'.`);
    const { types: t, update: u } = options;
    if (t !== undefined && t !== null) {
      if (typeof t !== 'object' || typeof t[Symbol.iterator] !== 'function') throw new TypeError(`${what}: Failed to read the 'types' property from 'StartViewTransitionOptions': The provided value cannot be converted to a sequence.`);
      types = [...t].map((v) => `${v}`);
    }
    if (u !== undefined && u !== null) {
      if (typeof u !== 'function') throw new TypeError(`${what}: Failed to read the 'update' property from 'StartViewTransitionOptions': The provided value is not a function.`);
      callback = u;
    }
  }
  if (root === document.documentElement) root = null;
  const s = make(callback, types, root), { object } = s;
  if (d !== document || document.visibilityState === 'hidden' || !document.documentElement) {
    skip(s, N.isActive() && d === document ? error('InvalidStateError', 'Transition was aborted because of invalid state') : error('AbortError', 'Transition was skipped because the document is not active'));
    return object;
  }
  if (root && !N.anim('moveIn', root)) { skip(s, error('InvalidStateError', 'Transition was aborted because of invalid state: the element is not connected')); return object; }
  begin(s, types);
  return object;
}
/** One that shows how another document comes, for the document that goes. */
function leaving(types) {
  const s = make(null, types);
  begin(s, types);
  s.called = true;
  // Nobody is left to complain to.
  s.ready.promise.catch(() => {});
  return { object: s.object, capture() {
    if (isOn(s)) N.anim('moveFrame');
    if (!isOn(s)) return null;
    const wrong = N.anim('moveHold');
    if (wrong) { skip(s, problem(wrong)); return null; }
    s.phase = 'held';
    global.addEventListener('pagehide', () => { s.update.ok(); skip(s, error('AbortError', 'Transition was skipped because the document has changed')); s.finished.ok(); }, { once: true });
    return [...s.types];
  } };
}
/** And for the one that comes. */
function arriving(types) {
  const s = make(null, types);
  s.phase = 'arrived';
  s.called = s.settled = true;
  s.update.ok();
  begin(s, types);
  return s.object;
}

class CSSViewTransitionRule extends CSSRule {
  #navigation; #types; #none;
  constructor(key = 0, sheet, parent, body) {
    super(key, sheet, parent);
    [this.#navigation, this.#types] = N.crossing(body);
  }
  get navigation() { return this.#navigation; }
  get types() { return Object.freeze(this.#types ?? (this.#none ??= [])); }
  get cssText() {
    const { navigation: n } = this, t = this.#types;
    return `@view-transition { ${n && `navigation: ${n}; `}${t ? `types: ${t.map((w) => N.escapeCss(w)).join(' ') || 'none'}; ` : ''}}`;
  }
}
expose('CSSViewTransitionRule', CSSViewTransitionRule);
Object.defineProperty(CSSViewTransitionRule, 'length', { value: 0, configurable: true });
return { start, step, leaving, arriving, CSSViewTransitionRule, activeOf: (root) => all.get(root)?.object ?? null };
})
