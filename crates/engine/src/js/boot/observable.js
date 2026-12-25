(function (N, global, T) {
'use strict';
// Observables (https://wicg.github.io/observable/). `T` has what the other
// parts share.
const { Object, Reflect, TypeError, RangeError, Promise, EventTarget, Symbol, AbortSignal, AbortController, signalState, secret, SECRET, expose, extend, need, dictionary, call } = T;
const callable = (f) => typeof f === 'function', isObject = (v) => v !== null && (typeof v === 'object' || callable(v));
const alive = () => !N.isPage() || N.isActive();
const isPromise = (v) => { if (!isObject(v)) return false; try { Reflect.apply(then, v, [undefined, () => {}]); return true; } catch { return false; } };
const then = Promise.prototype.then, listenTo = EventTarget.prototype.addEventListener;
const func = (f, method, n = 1) => { if (!callable(f)) throw new TypeError(`Failed to execute '${method}' on 'Observable': parameter ${n} is not of type 'Function'.`); return f; };
/** Has `f` called before pages hear that a signal is aborted. */
const onAbort = (signal, f) => { signalState(signal).steps.push(f); };
const signalOf = (options) => {
  const { signal } = dictionary(options, 'SubscribeOptions');
  if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError("Failed to read the 'signal' property from 'SubscribeOptions': Failed to convert value to 'AbortSignal'.");
  return signal;
};

class Subscriber {
  #active = true; #control = new AbortController(); #undo = []; #watchers = [];
  constructor(key = 0) { secret(key); }
  get active() { return this.#active; }
  get signal() { return this.#control.signal; }
  next(value) { need(arguments, 1, 'next', 'Subscriber'); if (!this.#active || !alive()) return; for (const w of [...this.#watchers]) w.next(value); }
  error(error) {
    need(arguments, 1, 'error', 'Subscriber');
    if (!this.#active) { N.report(error); return; }
    if (!alive()) return;
    close(this, [error]);
    for (const w of [...this.#watchers]) w.error(error);
  }
  complete() {
    if (!this.#active || !alive()) return;
    close(this, []);
    for (const w of [...this.#watchers]) w.complete();
  }
  addTeardown(teardown) {
    need(arguments, 1, 'addTeardown', 'Subscriber');
    if (!callable(teardown)) throw new TypeError("Failed to execute 'addTeardown' on 'Subscriber': parameter 1 is not of type 'Function'.");
    if (!alive()) return;
    if (this.#active) this.#undo.push(teardown); else call(teardown);
  }
  static close(s, why) {
    if (!s.#active) return;
    s.#active = false;
    s.#control.abort(...why);
    for (const f of s.#undo.reverse()) { if (!alive()) return; call(f); }
  }
  static add(s, w) { s.#watchers.push(w); }
  static drop(s, w, why) { const i = s.#watchers.indexOf(w); if (i >= 0) s.#watchers.splice(i, 1); if (!s.#watchers.length) close(s, [why]); }
}
const { close, add, drop } = Subscriber;
for (const k of ['close', 'add', 'drop']) delete Subscriber[k];

/** Has a watcher (`next`, `error`, `complete`) hear from an observable. */
let listen;
const nothing = () => {};
const watcher = (w) => ({ next: w.next ?? nothing, error: w.error ?? N.report, complete: w.complete ?? nothing });
/** An observable that hands on what another tells, but for what `w` changes. */
const derived = (source, make) => new Observable((s) => {
  const w = make(s);
  listen(source, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => s.complete(), ...w }, s.signal);
});
/** Calls a function of the page. If that throws, the subscriber hears of it. */
const attempt = (s, f, ...args) => { try { return { value: f(...args) }; } catch (e) { s.error(e); return null; } };
/** A promise that `run` settles; the subscription ends with it. */
function promised(source, options, run) {
  const outer = signalOf(options);
  const c = new AbortController(), signal = outer ? AbortSignal.any([c.signal, outer]) : c.signal;
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise((ok, no) => {
    onAbort(signal, () => no(signal.reason));
    const tools = { ok, no, stop(e) { no(e); c.abort(e); }, end(v) { ok(v); c.abort(); } };
    listen(source, { error: no, ...run(tools) }, signal);
  });
}

class Observable {
  #start; #running = null;
  constructor(callback) { need(arguments, 1, 'constructor', 'Observable'); if (!callable(callback)) throw new TypeError("Failed to construct 'Observable': parameter 1 is not of type 'Function'."); this.#start = callback; }
  static {
    listen = (o, w, signal) => {
      if (!alive()) return;
      w = watcher(w);
      let s = o.#running;
      const joins = s?.active;
      if (!joins) s = o.#running = new Subscriber(SECRET);
      add(s, w);
      if (signal) { if (signal.aborted) drop(s, w, signal.reason); else onAbort(signal, () => drop(s, w, signal.reason)); }
      if (joins) return;
      const start = o.#start;
      try { start(s); } catch (e) { s.error(e); }
    };
  }
  subscribe(observer = undefined, options = undefined) {
    this.#start;
    const w = {};
    if (callable(observer)) w.next = (v) => call(observer, undefined, v);
    else {
      const d = dictionary(observer, 'SubscriptionObserver');
      for (const k of ['complete', 'error', 'next']) { const f = d[k]; if (f === undefined) continue; if (!callable(f)) throw new TypeError(`Failed to read the '${k}' property from 'SubscriptionObserver': The provided value is not of type 'Function'.`); w[k] = (...a) => call(f, undefined, ...a); }
    }
    listen(this, w, signalOf(options));
  }
  static from(value) {
    need(arguments, 1, 'from', 'Observable');
    if (!isObject(value)) throw new TypeError("Failed to execute 'from' on 'Observable': Cannot convert value to an Observable. Input value must be an Observable, async iterable, iterable, or Promise.");
    if (#start in value) return value;
    const get = (k, what) => { const f = value[k]; if (f !== undefined && f !== null && !callable(f)) throw new TypeError(`Failed to execute 'from' on 'Observable': ${what} must be a function.`); return f; };
    if (get(Symbol.asyncIterator, '@@asyncIterator')) return new Observable((s) => {
      if (s.signal.aborted) return;
      let it, next;
      try { it = value[Symbol.asyncIterator](); if (!isObject(it)) throw new TypeError('The async iterator is not an object.'); next = it.next; } catch (e) { s.error(e); return; }
      if (s.signal.aborted) return;
      let over = false;
      onAbort(s.signal, () => {
        if (over) return;
        try {
          const f = it.return;
          if (f === undefined || f === null) return;
          const r = Reflect.apply(f, it, [s.signal.reason]);
          Promise.resolve(r).then((r) => { if (!isObject(r)) throw new TypeError('The result of return() is not an object.'); }).catch(N.report);
        } catch (e) { N.report(e); }
      });
      const step = () => {
        if (s.signal.aborted) return;
        let p;
        try { p = Promise.resolve(Reflect.apply(next, it, [])); } catch (e) { p = Promise.reject(e); }
        p.then((r) => {
          if (s.signal.aborted) return;
          let done, v;
          try { if (!isObject(r)) throw new TypeError('The result of next() is not an object.'); done = r.done; if (!done) v = r.value; } catch (e) { over = true; s.error(e); return; }
          if (done) { over = true; s.complete(); return; }
          s.next(v); step();
        }, (e) => { over = true; s.error(e); });
      };
      step();
    });
    if (get(Symbol.iterator, '@@iterator')) return new Observable((s) => {
      if (s.signal.aborted) return;
      let it, next, over = false;
      try { it = value[Symbol.iterator](); if (!isObject(it)) throw new TypeError('The iterator is not an object.'); next = it.next; } catch (e) { s.error(e); return; }
      if (s.signal.aborted) return;
      onAbort(s.signal, () => { if (over) return; try { const f = it.return; if (f !== undefined && f !== null && !isObject(Reflect.apply(f, it, []))) throw new TypeError('The result of return() is not an object.'); } catch (e) { N.report(e); } });
      while (true) {
        let done, v;
        try { const r = Reflect.apply(next, it, []); if (!isObject(r)) throw new TypeError('The result of next() is not an object.'); done = r.done; if (!done) v = r.value; } catch (e) { over = true; s.error(e); return; }
        if (done) { over = true; s.complete(); return; }
        s.next(v);
        if (s.signal.aborted) return;
      }
    });
    if (isPromise(value)) return new Observable((s) => { Reflect.apply(then, value, [(v) => { s.next(v); s.complete(); }, (e) => s.error(e)]); });
    throw new TypeError("Failed to execute 'from' on 'Observable': Cannot convert value to an Observable. Input value must be an Observable, async iterable, iterable, or Promise.");
  }
  takeUntil(value) {
    this.#start; need(arguments, 1, 'takeUntil', 'Observable');
    const until = Observable.from(value);
    return new Observable((s) => {
      listen(until, { next: () => s.complete(), error: () => s.complete() }, s.signal);
      if (s.active) listen(this, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => s.complete() }, s.signal);
    });
  }
  map(mapper) { this.#start; func(mapper, 'map'); return derived(this, (s, i = 0) => ({ next: (v) => { const r = attempt(s, mapper, v, i++); if (r) s.next(r.value); } })); }
  filter(predicate) { this.#start; func(predicate, 'filter'); return derived(this, (s, i = 0) => ({ next: (v) => { if (attempt(s, predicate, v, i++)?.value) s.next(v); } })); }
  take(amount) {
    this.#start; need(arguments, 1, 'take', 'Observable');
    amount = count(amount);
    return new Observable((s) => {
      let left = amount;
      if (!left) { s.complete(); return; }
      listen(this, { next: (v) => { s.next(v); if (!--left) s.complete(); }, error: (e) => s.error(e), complete: () => s.complete() }, s.signal);
    });
  }
  drop(amount) { this.#start; need(arguments, 1, 'drop', 'Observable'); amount = count(amount); return derived(this, (s, left = amount) => ({ next: (v) => { if (left > 0) left--; else s.next(v); } })); }
  flatMap(mapper) {
    this.#start; func(mapper, 'flatMap');
    return derived(this, (s) => {
      let i = 0, busy = false, over = false;
      const queue = [];
      const run = (v) => {
        const o = attempt(s, () => Observable.from(mapper(v, i++)));
        if (!o) return;
        listen(o.value, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => { if (queue.length) run(queue.shift()); else { busy = false; if (over) s.complete(); } } }, s.signal);
      };
      return { next: (v) => { if (busy) queue.push(v); else { busy = true; run(v); } }, complete: () => { over = true; if (!busy && !queue.length) s.complete(); } };
    });
  }
  switchMap(mapper) {
    this.#start; func(mapper, 'switchMap');
    return derived(this, (s) => {
      let i = 0, inner = null, over = false;
      return {
        next: (v) => {
          inner?.abort();
          const c = inner = new AbortController();
          const o = attempt(s, () => Observable.from(mapper(v, i++)));
          if (!o) return;
          listen(o.value, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => { if (over) s.complete(); else if (inner === c) inner = null; } }, AbortSignal.any([c.signal, s.signal]));
        },
        complete: () => { over = true; if (!inner) s.complete(); },
      };
    });
  }
  inspect(inspector = undefined) {
    this.#start;
    const d = {};
    if (callable(inspector)) d.next = inspector;
    else { const o = dictionary(inspector, 'ObservableInspector'); for (const k of ['abort', 'complete', 'error', 'next', 'subscribe']) { const f = o[k]; if (f === undefined) continue; if (!callable(f)) throw new TypeError(`Failed to read the '${k}' property from 'ObservableInspector': The provided value is not of type 'Function'.`); d[k] = f; } }
    return new Observable((s) => {
      if (d.subscribe) { try { (0, d.subscribe)(); } catch (e) { s.error(e); return; } }
      let watch = true;
      if (d.abort) onAbort(s.signal, () => { if (watch) call(d.abort, undefined, s.signal.reason); });
      const tell = (f, ...a) => { if (!f) return true; try { f(...a); return true; } catch (e) { watch = false; s.error(e); return false; } };
      listen(this, {
        next: (v) => { if (tell(d.next, v)) s.next(v); },
        error: (e) => { watch = false; if (tell(d.error, e)) s.error(e); },
        complete: () => { watch = false; if (tell(d.complete)) s.complete(); },
      }, s.signal);
    });
  }
  catch(callback) {
    this.#start; func(callback, 'catch');
    return derived(this, (s) => ({ error: (e) => {
      const o = attempt(s, () => Observable.from(callback(e)));
      if (o) listen(o.value, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => s.complete() }, s.signal);
    } }));
  }
  finally(callback) { this.#start; func(callback, 'finally'); return new Observable((s) => { s.addTeardown(callback); listen(this, { next: (v) => s.next(v), error: (e) => s.error(e), complete: () => s.complete() }, s.signal); }); }
  toArray(options = undefined) { try { this.#start; const l = []; return promised(this, options, (p) => ({ next: (v) => { l.push(v); }, complete: () => p.ok(l) })); } catch (e) { return Promise.reject(e); } }
  forEach(callback, options = undefined) { try { this.#start; func(callback, 'forEach'); let i = 0; return promised(this, options, (p) => ({ next: (v) => { try { callback(v, i++); } catch (e) { p.stop(e); } }, complete: () => p.ok(undefined) })); } catch (e) { return Promise.reject(e); } }
  every(predicate, options = undefined) { try { this.#start; func(predicate, 'every'); let i = 0; return promised(this, options, (p) => ({ next: (v) => { try { if (!predicate(v, i++)) p.end(false); } catch (e) { p.stop(e); } }, complete: () => p.ok(true) })); } catch (e) { return Promise.reject(e); } }
  first(options = undefined) { try { this.#start; return promised(this, options, (p) => ({ next: (v) => p.end(v), complete: () => p.no(new RangeError('No values in Observable')) })); } catch (e) { return Promise.reject(e); } }
  last(options = undefined) { try { this.#start; let any = false, last; return promised(this, options, (p) => ({ next: (v) => { any = true; last = v; }, complete: () => any ? p.ok(last) : p.no(new RangeError('No values in Observable')) })); } catch (e) { return Promise.reject(e); } }
  find(predicate, options = undefined) { try { this.#start; func(predicate, 'find'); let i = 0; return promised(this, options, (p) => ({ next: (v) => { try { if (predicate(v, i++)) p.end(v); } catch (e) { p.stop(e); } }, complete: () => p.ok(undefined) })); } catch (e) { return Promise.reject(e); } }
  some(predicate, options = undefined) { try { this.#start; func(predicate, 'some'); let i = 0; return promised(this, options, (p) => ({ next: (v) => { try { if (predicate(v, i++)) p.end(true); } catch (e) { p.stop(e); } }, complete: () => p.ok(false) })); } catch (e) { return Promise.reject(e); } }
  reduce(reducer, initialValue = undefined, options = undefined) { try {
    this.#start; func(reducer, 'reduce');
    let i = 0, any = arguments.length > 1 && initialValue !== undefined || arguments.length > 1, sum = initialValue;
    return promised(this, options, (p) => ({
      next: (v) => { if (!any) { any = true; sum = v; i++; return; } try { sum = reducer(sum, v, i++); } catch (e) { p.stop(e); } },
      complete: () => any ? p.ok(sum) : p.no(new TypeError('Reduce of empty observable with no initial value')),
    }));
    } catch (e) { return Promise.reject(e); }
  }
}
const count = (v) => { v = +v; return v !== v || v - v !== 0 ? 0 : Math.trunc(v) < 0 ? 2 ** 64 + Math.trunc(v) : Math.trunc(v); };
const { Math } = T;
for (const [k, n] of [['subscribe', 0], ['inspect', 0], ['toArray', 0], ['forEach', 1], ['every', 1], ['first', 0], ['last', 0], ['find', 1], ['some', 1], ['reduce', 1]]) Object.defineProperty(Observable.prototype[k], 'length', { value: n, configurable: true });
expose('Observable', Observable);
expose('Subscriber', Subscriber);
return {
  when(target, type, options) {
    const { capture, passive } = dictionary(options, 'ObservableEventListenerOptions');
    return new Observable((s) => {
      if (s.signal.aborted) return;
      const o = { capture: !!capture, signal: s.signal };
      if (passive !== undefined) o.passive = !!passive;
      Reflect.apply(listenTo, target, [type, (e) => s.next(e), o]);
    });
  },
};
})
