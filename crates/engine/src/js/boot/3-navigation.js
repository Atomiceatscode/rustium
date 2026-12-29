// ---- the Navigation API --------------------------------------------------

// Nothing here does much until a page asks for `navigation`, as nobody could
// tell the difference.
const navs = {
  /** The event of the navigation that goes on, and the promises given for it. */
  event: null, tracker: null,
  /** The promises for the next event, and those for entries by key. */
  upcoming: null, traversals: new Map(),
  transition: null, activation: undefined,
  /** Where the page was before the change that comes next. */
  from: null, before: [],
  /** The event whose traversal its handlers have let through. */
  passing: null,
  /** How many navigations are in each other. */
  depth: 0,
};
let navigationObject = null;
const deferred = () => { const d = {}; d.promise = new Promise((a, b) => { d.resolve = a; d.reject = b; }); return d; };
const promiseThen = Promise.prototype.then;
const afterwards = (p, f, g) => Reflect.apply(promiseThen, p, [f, g]);
const ignored = (p) => { afterwards(p, undefined, () => {}); return p; };
const isCurrentPage = () => (N.navStage() & 1) !== 0;
const abortError = (message = 'Navigation was aborted') => error('AbortError', message);
/** Calls back when all promises are fulfilled or one is not. */
function awaitAll(list, ok, fail) {
  let left = list.length, failed = false;
  if (!left) return void afterwards(Promise.resolve(), ok);
  for (const p of list) afterwards(p, () => { if (--left === 0) ok(); }, (e) => { if (!failed) { failed = true; fail(e); } });
}

// Entries, by ID. Those that are gone keep what was last known.
const navEntries = new Map();
const entryData = new WeakMap();
const dataOf = (e) => { const d = entryData.get(e); if (!d) throw new TypeError('Illegal invocation'); return d; };
const stateOfEntry = (d) => { const l = N.navState(d.id) ?? d.state; return l === undefined ? undefined : unpack(l)[0]; };
class NavigationHistoryEntry extends EventTarget {
  constructor(key = 0, data) { secret(key); super(); entryData.set(this, data); }
  get url() { const d = dataOf(this); return isCurrentPage() ? d.url : ''; }
  get key() { const d = dataOf(this); return isCurrentPage() ? d.key : ''; }
  get id() { const d = dataOf(this); return isCurrentPage() ? d.id : ''; }
  get index() { dataOf(this); return isCurrentPage() ? pageEntries().indexOf(this) : -1; }
  get sameDocument() { const d = dataOf(this); return isCurrentPage() && (pageEntries(), d.same); }
  getState() { const d = dataOf(this); return isCurrentPage() ? stateOfEntry(d) : undefined; }
}
N.handlers(NavigationHistoryEntry.prototype, ['dispose']);
expose('NavigationHistoryEntry', NavigationHistoryEntry);
let entryAt = -1;
const entryObject = ([key, id, url, same]) => {
  let e = navEntries.get(id);
  if (!e) navEntries.set(id, e = new NavigationHistoryEntry(SECRET, { key, id, url, same }));
  dataOf(e).same = same;
  return e;
};
/** All entries. The number of the current one is `entryAt` then. */
function pageEntries() {
  const l = N.navEntries();
  if (!l) { entryAt = -1; return []; }
  entryAt = l.shift();
  return l.map(entryObject);
}
const currentOne = () => { const l = pageEntries(); return l[entryAt] ?? null; };

/** The current entry changed. Those that wait for it hear of that. */
function entriesChanged(type) {
  if (!navigationObject) return;
  const { from, before } = navs, now = pageEntries(), current = now[entryAt], t = navs.tracker;
  if (!current || !from) return;
  if (t) {
    t.entry = current;
    if (t.state !== undefined) N.navState(dataOf(current).id, t.state);
    t.committed.resolve(current);
  }
  if (navs.transition) transitions.get(navs.transition).committed.resolve();
  N.fire(navigationObject, new NavigationCurrentEntryChangeEvent('currententrychange', { navigationType: type, from }));
  disposeOf(before, now);
}
/** Entries are gone, and with them the hope to go there. */
function disposeOf(before, now) {
  for (const e of before) {
    if (now.includes(e)) continue;
    const { id, key } = dataOf(e);
    navEntries.delete(id);
    if (!now.some((o) => dataOf(o).key === key)) refuseTravel(key);
    N.fire(e, 'dispose');
  }
}
function refuseTravel(key) {
  const t = navs.traversals.get(key);
  if (!t) return;
  navs.traversals.delete(key);
  const reason = abortError();
  t.committed.reject(reason); t.finished.reject(reason);
}
let beforePruning = [];
register('pruning', () => { if (navigationObject) beforePruning = pageEntries(); });
register('pruned', () => { if (navigationObject) { const l = beforePruning; beforePruning = []; disposeOf(l, pageEntries()); } });
function noteEntries() {
  if (!navigationObject) return;
  navs.from = currentOne(); navs.before = pageEntries();
  for (const e of navs.before) { const d = dataOf(e); d.state = N.navState(d.id); }
}
/** Gives the page another address, without loading anything. */
function changeUrl(href, replace, value, packed, note) {
  noteEntries();
  state = value;
  states.set(++stateId, state);
  N.setPageUrl(href, replace, stateId, packed);
  if (note !== undefined && navigationObject) { const c = currentOne(); if (c) N.navState(dataOf(c).id, note); }
  entriesChanged(replace ? 'replace' : 'push');
}

const transitions = new WeakMap();
const fieldOf = (map, o, k) => { const d = map.get(o); if (!d) throw new TypeError('Illegal invocation'); return d[k]; };
class NavigationTransition {
  constructor(key = 0, d) { secret(key); transitions.set(this, d); }
  get navigationType() { return fieldOf(transitions, this, 'type'); }
  get from() { return fieldOf(transitions, this, 'from'); }
  get to() { return fieldOf(transitions, this, 'to'); }
  get committed() { return transitions.get(this)?.committed.promise ?? Promise.reject(new TypeError('Illegal invocation')); }
  get finished() { return transitions.get(this)?.finished.promise ?? Promise.reject(new TypeError('Illegal invocation')); }
}
expose('NavigationTransition', NavigationTransition);
const destinations = new WeakMap();
class NavigationDestination {
  constructor(key = 0, d) { secret(key); destinations.set(this, d); }
  get url() { return fieldOf(destinations, this, 'url'); }
  get key() { const k = fieldOf(destinations, this, 'key'); return isCurrentPage() ? k : ''; }
  get id() { const id = fieldOf(destinations, this, 'id'); return isCurrentPage() ? id : ''; }
  get index() { const e = fieldOf(destinations, this, 'entry'); return e ? e.index : -1; }
  get sameDocument() { return fieldOf(destinations, this, 'same'); }
  getState() { const s = fieldOf(destinations, this, 'state'); return s === undefined ? undefined : unpack(s)[0]; }
}
expose('NavigationDestination', NavigationDestination);
class NavigationActivation {
  #d;
  constructor(key = 0, d) { secret(key); this.#d = d; }
  get from() { return this.#d.from; }
  get entry() { return this.#d.entry; }
  get navigationType() { return this.#d.type; }
}
expose('NavigationActivation', NavigationActivation);

const navigationTypes = ['push', 'replace', 'reload', 'traverse'];
const oneOf = (v, list, what) => { v = `${v}`; if (!list.includes(v)) throw new TypeError(`${what}: The provided value '${v}' is not a valid enum value.`); return v; };
const dictionary = (v, what) => { if (v === undefined || v === null) return {}; if (typeof v !== 'object' && !callable(v)) throw new TypeError(`${what}: The provided value is not of type 'object'.`); return v; };
const viewTransitionOf = (d, what) => { const v = d.viewTransition ?? null; if (v !== null && !(callable(global.ViewTransition) && v instanceof global.ViewTransition)) throw new TypeError(`${what}: Failed to read the 'viewTransition' property: Failed to convert value to 'ViewTransition'.`); return v; };
class PageRevealEvent extends Event {
  #transition;
  constructor(type, init = undefined) {
    const what = "Failed to construct 'PageRevealEvent'";
    if (!arguments.length) throw new TypeError(`${what}: 1 argument required, but only 0 present.`);
    super(type, init);
    this.#transition = viewTransitionOf(dictionary(init, what), what);
  }
  get viewTransition() { return this.#transition; }
}
expose('PageRevealEvent', PageRevealEvent);
class PageSwapEvent extends Event {
  #transition; #activation;
  constructor(type, init = undefined) {
    const what = "Failed to construct 'PageSwapEvent'";
    if (!arguments.length) throw new TypeError(`${what}: 1 argument required, but only 0 present.`);
    super(type, init);
    const d = dictionary(init, what), a = d.activation ?? null;
    if (a !== null && !(a instanceof NavigationActivation)) throw new TypeError(`${what}: Failed to read the 'activation' property: Failed to convert value to 'NavigationActivation'.`);
    this.#activation = a; this.#transition = viewTransitionOf(d, what);
  }
  get activation() { return this.#activation; }
  get viewTransition() { return this.#transition; }
}
expose('PageSwapEvent', PageSwapEvent);
register('revealed', (types) => { N.fire(global, new PageRevealEvent('pagereveal', types ? { viewTransition: lazily(9).arriving(types) } : {})); });
register('swapping', (type, list, types) => {
  const activation = list && new NavigationActivation(SECRET, { from: currentOne(), entry: entryObject(list), type });
  const t = types && lazily(9).leaving(types);
  N.fire(global, new PageSwapEvent('pageswap', { activation, viewTransition: t ? t.object : null }));
  return t ? t.capture() : null;
});
class NavigationCurrentEntryChangeEvent extends Event {
  #type = null; #from;
  constructor(type, init) {
    const what = "Failed to construct 'NavigationCurrentEntryChangeEvent'";
    if (arguments.length < 2) throw new TypeError(`${what}: 2 arguments required, but only ${arguments.length} present.`);
    super(type, init);
    const { from, navigationType = null } = dictionary(init, what);
    if (!(from instanceof NavigationHistoryEntry)) throw new TypeError(`${what}: Failed to read the 'from' property from 'NavigationCurrentEntryChangeEventInit': Required member is undefined.`);
    this.#type = navigationType === null ? null : oneOf(navigationType, navigationTypes, what); this.#from = from;
  }
  get navigationType() { return this.#type; }
  get from() { return this.#from; }
}
expose('NavigationCurrentEntryChangeEvent', NavigationCurrentEntryChangeEvent);

let interception, freshEvent;
class NavigateEvent extends Event {
  #d = {};
  /** How far things are, for events made here. */
  #s = null;
  static {
    interception = (e) => e.#s;
    freshEvent = (init, s) => { const e = new NavigateEvent('navigate', init); e.#s = s; s.setInfo = (v) => { e.#d.info = v; }; return e; };
  }
  constructor(type, init) {
    const what = "Failed to construct 'NavigateEvent'";
    if (arguments.length < 2) throw new TypeError(`${what}: 2 arguments required, but only ${arguments.length} present.`);
    super(type, init);
    const o = dictionary(init, what), d = this.#d;
    const of = (k, cls, other) => {
      const v = o[k];
      if (other === null && (v === undefined || v === null)) return null;
      if (!(v instanceof cls)) throw new TypeError(`${what}: Failed to read the '${k}' property from 'NavigateEventInit': Failed to convert value to '${cls.name}'.`);
      return v;
    };
    d.canIntercept = !!o.canIntercept; d.destination = of('destination', NavigationDestination);
    d.downloadRequest = o.downloadRequest === undefined || o.downloadRequest === null ? null : `${o.downloadRequest}`;
    d.formData = of('formData', FormData, null); d.hasUAVisualTransition = !!o.hasUAVisualTransition; d.hashChange = !!o.hashChange; d.info = o.info;
    d.navigationType = o.navigationType === undefined ? 'push' : oneOf(o.navigationType, navigationTypes, what);
    d.signal = of('signal', AbortSignal); d.userInitiated = !!o.userInitiated;
    d.sourceElement = o.sourceElement === undefined || o.sourceElement === null ? null : o.sourceElement;
    if (d.sourceElement !== null && !(d.sourceElement.nodeType === 1)) throw new TypeError(`${what}: Failed to read the 'sourceElement' property from 'NavigateEventInit': Failed to convert value to 'Element'.`);
  }
  get navigationType() { return this.#d.navigationType; }
  get destination() { return this.#d.destination; }
  get canIntercept() { return this.#d.canIntercept; }
  get userInitiated() { return this.#d.userInitiated; }
  get hashChange() { return this.#d.hashChange; }
  get signal() { return this.#d.signal; }
  get formData() { return this.#d.formData; }
  get downloadRequest() { return this.#d.downloadRequest; }
  get info() { return this.#d.info; }
  get hasUAVisualTransition() { return this.#d.hasUAVisualTransition; }
  get sourceElement() { return this.#d.sourceElement; }
  #check(what) {
    if (!isCurrentPage()) throw error('InvalidStateError', `Failed to execute '${what}' on 'NavigateEvent': The document is not fully active.`);
    if (!this.isTrusted || !this.#s) throw error('SecurityError', `Failed to execute '${what}' on 'NavigateEvent': ${what}() may only be called on trusted events.`);
    if (this.defaultPrevented) throw error('InvalidStateError', `Failed to execute '${what}' on 'NavigateEvent': The event has been canceled.`);
  }
  intercept(options = {}) {
    const what = "Failed to execute 'intercept' on 'NavigateEvent'", o = dictionary(options, what), s = this.#s;
    const f = (k) => { const v = o[k]; if (v !== undefined && !callable(v)) throw new TypeError(`${what}: Failed to read the '${k}' property from 'NavigationInterceptOptions': The given value is not a function.`); return v; };
    const choice = (k) => o[k] === undefined ? undefined : oneOf(o[k], ['after-transition', 'manual'], what);
    const focus = choice('focusReset'), handler = f('handler'), early = f('precommitHandler'), scroll = choice('scroll');
    this.#check('intercept');
    if (!this.#d.canIntercept) throw error('SecurityError', `${what}: A navigation with URL '${this.#d.destination.url}' cannot be intercepted by in a window with origin '${origin()}' and URL '${N.pageUrl()}'.`);
    if (!s.dispatching) throw error('InvalidStateError', `${what}: The event is no longer being dispatched.`);
    if (early && !this.cancelable) throw error('InvalidStateError', `${what}: A precommitHandler can only be set for a cancelable event.`);
    if (s.phase === 'none') s.phase = 'intercepted';
    if (early) s.early.push(early);
    if (handler) s.handlers.push(handler);
    if (focus) s.focus = focus;
    if (scroll) s.scroll = scroll;
  }
  scroll() {
    this.#check('scroll');
    if (this.#s.phase !== 'committed') throw error('InvalidStateError', "Failed to execute 'scroll' on 'NavigateEvent': The navigation has not been committed, or has finished or scrolled already.");
    scrollFor(this);
  }
}
expose('NavigateEvent', NavigateEvent);

const controllers = new WeakMap();
class NavigationPrecommitController {
  constructor(key = 0, event) { secret(key); controllers.set(this, event); }
  #event(what) {
    const e = controllers.get(this), s = interception(e);
    if (!isCurrentPage() || s.phase !== 'intercepted' || e.signal.aborted) throw error('InvalidStateError', `Failed to execute '${what}' on 'NavigationPrecommitController': The navigation has already been committed or is over.`);
    return e;
  }
  redirect(url, options = {}) {
    const what = "Failed to execute 'redirect' on 'NavigationPrecommitController'";
    need(arguments, 1, 'redirect', 'NavigationPrecommitController');
    url = usv(url);
    const o = dictionary(options, what), how = o.history === undefined ? 'auto' : oneOf(o.history, ['auto', 'push', 'replace'], what);
    const e = this.#event('redirect'), s = interception(e), d = destinations.get(e.destination);
    if (s.type !== 'push' && s.type !== 'replace') throw error('InvalidStateError', `${what}: Only new navigations can be redirected.`);
    const p = N.url(url, N.baseUrl());
    if (!p) throw error('SyntaxError', `${what}: Invalid URL '${url}'.`);
    if (!mayShow(p)) throw error('SecurityError', `${what}: The document cannot have the address '${p[HREF]}'.`);
    if (how !== 'auto') { s.type = how; if (navs.transition) transitions.get(navs.transition).type = how; }
    if (o.state !== undefined) { const l = pack(o.state, [], what); if (s.tracker) s.tracker.state = d.state = s.note = l; }
    d.url = p[HREF];
    if (o.info !== undefined) s.setInfo(o.info);
  }
  addHandler(handler) {
    need(arguments, 1, 'addHandler', 'NavigationPrecommitController');
    if (!callable(handler)) throw new TypeError("Failed to execute 'addHandler' on 'NavigationPrecommitController': parameter 1 is not of type 'Function'.");
    interception(this.#event('addHandler')).handlers.push(handler);
  }
}
expose('NavigationPrecommitController', NavigationPrecommitController);

/** Whether the document could have an address without loading another. */
function mayShow(p) {
  const here = pageParts();
  if (![PROTOCOL, USERNAME, PASSWORD, HOST].every((i) => p[i] === here[i])) return false;
  if (/^https?:$/.test(p[PROTOCOL])) return true;
  return p[PATHNAME] === here[PATHNAME] && (p[PROTOCOL] === 'file:' || p[SEARCH] === here[SEARCH]);
}
const splitHash = (href) => { const i = href.indexOf('#'); return i < 0 ? [href, null] : [href.slice(0, i), href.slice(i)]; };

/** Asks whether a navigation may go on. Gives 0 if not, 1 if so, and 2 for a
 * traversal that becomes one within the document. */
function navigating(o) {
  if (!navigationObject) return 1;
  if (navs.depth > 60) throw error('SecurityError', 'Too many navigations within each other.');
  navs.depth++;
  try { return askAbout(o); } finally { navs.depth--; }
}
function askAbout(o) {
  const current = currentOne();
  if (!current) { navs.upcoming = null; return 1; }
  let t;
  if (o.entry) { const { key } = dataOf(o.entry); t = navs.traversals.get(key); navs.traversals.delete(key); }
  else { t = navs.upcoming; navs.upcoming = null; }
  // What hears of the end of one navigation may begin others.
  for (let i = 0; navs.event; i++) { if (i > 100) return 0; abortNavigation(); }
  if (!isCurrentPage()) return 0;
  navs.tracker = t ?? null;
  const to = N.url(o.url), here = N.pageUrl(), traverse = o.type === 'traverse';
  // Links to parts of the page keep the state.
  const given = t?.state ?? (o.type === 'reload' || o.same && !traverse && !o.classic && !t ? N.navState(dataOf(currentOne()).id) : undefined);
  const note = o.entry ? N.navState(dataOf(o.entry).id) : given;
  const destination = new NavigationDestination(SECRET, { url: to[HREF], entry: o.entry, key: o.entry ? dataOf(o.entry).key : '', id: o.entry ? dataOf(o.entry).id : '', same: o.same, state: note });
  const controller = new AbortController();
  const s = { phase: 'none', dispatching: true, handlers: [], early: [], type: o.type, tracker: t, note: given, moves: 0, scrolled: [0, 0], classic: o.classic };
  const [base, hash] = splitHash(to[HREF]), [base2, hash2] = splitHash(here);
  const e = freshEvent({
    cancelable: !traverse || o.same && !!o.top, navigationType: o.type, destination, canIntercept: mayShow(to) && (o.same || !traverse), userInitiated: !!o.user,
    hashChange: o.same && !o.classic && o.type !== 'reload' && base === base2 && hash !== hash2,
    signal: controller.signal, formData: o.formData ?? null, downloadRequest: o.download ?? null, info: t?.info, sourceElement: o.source ?? null,
  }, s);
  navs.event = e;
  N.fire(navigationObject, e);
  s.dispatching = false;
  if (e.defaultPrevented || e.signal.aborted) {
    if (!e.signal.aborted) abortNavigation();
    return 0;
  }
  if (!isCurrentPage()) return 0;
  noteEntries();
  if (s.phase !== 'none') {
    const d = { type: s.type, from: navs.from, to: destination, committed: deferred(), finished: deferred() };
    ignored(d.committed.promise); ignored(d.finished.promise);
    navs.transition = new NavigationTransition(SECRET, d);
    if (s.early.length) {
      const c = new NavigationPrecommitController(SECRET, e);
      awaitAll(s.early.map((f) => beginHandler(f, [c])), () => {
        if (!isCurrentPage() || e.signal.aborted) return;
        if (!traverse) commitNow(e);
        else {
          navs.passing = e;
          if (!N.navGo(dataOf(o.entry).id)) { navs.passing = null; failNavigation(e, abortError()); }
        }
      }, (r) => failNavigation(e, r));
      return 0;
    }
    if (traverse) return 2;
    commitNow(e);
    return 0;
  }
  if (!o.same) { navs.tracker = null; return 1; }
  if (!traverse) awaitAll([], () => succeed(e));
  return 1;
}
const beginHandler = (f, args = []) => {
  try { return Promise.resolve(Reflect.apply(f, undefined, args)); } catch (r) { return Promise.reject(r); }
};
/** Makes the change that an intercepted navigation is about. */
function commitNow(e) {
  const s = interception(e);
  s.phase = 'committed';
  if (!s.classic) N.stop(true);
  if (s.type === 'reload') { noteEntries(); entriesChanged('reload'); }
  else changeUrl(destinations.get(e.destination).url, s.type === 'replace', s.classic ? s.classic.value : null, s.classic ? s.classic.packed : pack(null, [], ''), s.note);
  runHandlers(e);
}
/** Runs the handlers, now that the change is made. */
function runHandlers(e) {
  const s = interception(e);
  if (e.signal.aborted || !isCurrentPage()) return;
  s.moves = N.focusMoves(); s.scrolled = [global.scrollX, global.scrollY];
  awaitAll(s.handlers.map((f) => beginHandler(f)), () => succeed(e), (r) => failNavigation(e, r));
}
function succeed(e) {
  if (!isCurrentPage() || e.signal.aborted) return;
  const t = navs.tracker, { transition } = navs;
  navs.event = null;
  finishNavigation(e, true);
  N.fire(navigationObject, 'navigatesuccess');
  if (t) {
    if (navs.tracker === t) navs.tracker = null;
    t.finished.resolve(t.entry);
  }
  if (transition) {
    transitions.get(transition).finished.resolve();
    if (navs.transition === transition) navs.transition = null;
  }
}
function failNavigation(e, reason) {
  if (!isCurrentPage() || e.signal.aborted) return;
  finishNavigation(e, false);
  endNavigation(e, reason);
}
/** Ends what goes on, if anything, as something else begins. */
function abortNavigation(reason = undefined) {
  const e = navs.event;
  if (e) endNavigation(e, reason ?? abortError());
}
function endNavigation(e, reason) {
  const t = navs.tracker, { transition } = navs;
  navs.event = null; navs.tracker = null;
  if (interception(e).dispatching) N.cancel(e);
  abortSignal(e.signal, reason);
  if (t) { t.committed.reject(reason); t.finished.reject(reason); }
  const [message, filename, lineno, colno] = N.errorInfo(reason);
  N.fire(navigationObject, new global.ErrorEvent('navigateerror', { error: reason, message, filename, lineno, colno }));
  if (transition) {
    const d = transitions.get(transition);
    d.committed.reject(reason); d.finished.reject(reason);
    if (navs.transition === transition) navs.transition = null;
  }
}
function finishNavigation(e, ok) {
  const s = interception(e);
  if (s.phase !== 'committed' && s.phase !== 'scrolled') return;
  if (s.focus !== 'manual' && N.focusMoves() === s.moves) {
    const to = autofocusDelegate(document);
    if (to) to.focus(); else { N.setFocus(null); N.focusMoves(true); }
  }
  if (ok && s.phase === 'committed' && s.scroll !== 'manual') scrollFor(e);
  s.phase = 'finished';
}
function scrollFor(e) {
  const s = interception(e);
  s.phase = 'scrolled';
  const back = s.type === 'traverse';
  if (!back || global.scrollX === s.scrolled[0] && global.scrollY === s.scrolled[1]) N.scrollBack(back);
}

/** A copy of a form's data that belongs to this window. */
const copyForm = (from) => { const d = new FormData(); for (const [k, v] of from) d.append(k, v); return d; };
register('navigating', (type, url, same, user, source, form, download) => navigating({ type, url, same, user, source, download, formData: form && navigationObject ? copyForm(form) : null }));
register('travelling', (id, url, same, top) => {
  if (!navigationObject) return 1;
  const e = navs.passing;
  navs.passing = null;
  if (e && !e.signal.aborted && destinations.get(e.destination).id === id) { noteEntries(); return 2; }
  const entry = pageEntries().find((e) => dataOf(e).id === id);
  return entry ? navigating({ type: 'traverse', url, same, top, entry }) : 1;
});
/** A traversal that was asked for here will not be. */
register('travelEnded', (id) => {
  const e = navEntries.get(id);
  if (e) refuseTravel(dataOf(e).key);
});
register('navigated', () => {
  state = null;
  if (!navigationObject) return false;
  const s = navs.event && interception(navs.event);
  if (s?.note !== undefined) N.navState(dataOf(currentOne()).id, s.note);
  // Whether a handler takes care of the rest.
  const taken = !!s && s.phase !== 'none';
  entriesChanged(s ? s.type : 'push');
  return taken;
});
register('stopped', (gone) => {
  if (!navigationObject) return;
  abortNavigation();
  if (!gone) return;
  for (const t of [navs.upcoming, ...navs.traversals.values()]) if (t) { const e = abortError(); t.committed.reject(e); t.finished.reject(e); }
  navs.traversals.clear(); navs.upcoming = null;
});
register('popState', (id, list) => {
  const e = navs.event, s = e && interception(e);
  if (!states.has(id) && list) states.set(id, unpack(list)[0]);
  state = states.get(id) ?? null;
  N.atOnce(() => {
    entriesChanged('traverse');
    if (s && s.phase === 'intercepted') { s.phase = 'committed'; runHandlers(e); }
  });
});
register('poppedState', () => {
  const e = navs.event;
  N.fire(global, new global.PopStateEvent('popstate', { state }));
  if (e && interception(e).phase === 'none' && navs.event === e) awaitAll([], () => succeed(e));
});
/** `<meta http-equiv=refresh>` */
register('refresh', (content) => {
  const m = /^[\t\n\f\r ]*(\d+|(?=\.))[\d.]*(?:[\t\n\f\r ]*[;,]|[\t\n\f\r ]|$)[\t\n\f\r ]*([^]*)$/.exec(content);
  if (!m) return;
  let to = m[2].replace(/^url[\t\n\f\r ]*=[\t\n\f\r ]*/i, '');
  if (to[0] === '"' || to[0] === "'") to = to.slice(1).split(to[0])[0];
  const p = to ? N.url(to, N.baseUrl()) : pageParts();
  if (p && p[PROTOCOL] !== 'javascript:') setTimeout(() => { if (p[HREF] === N.pageUrl() && p[HREF].includes('#')) N.go(0); else N.navTo(p[HREF], 2); }, Math.min(m[1] * 1000, 2 ** 31 - 1));
});

class Navigation extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  entries() { return pageEntries(); }
  get currentEntry() { return currentOne(); }
  get transition() { return navs.transition; }
  get activation() {
    if (navs.activation === undefined) {
      const c = N.navCame(), entry = currentOne();
      if (!entry) return null;
      navs.activation = new NavigationActivation(SECRET, { from: c?.[1] && (c[0] !== 'traverse' || pageEntries().some((e) => dataOf(e).id === c[1][1])) ? entryObject(c[1]) : null, entry, type: c?.[0] ?? 'push' });
    }
    return navs.activation;
  }
  get canGoBack() { return pageEntries().length > 0 && entryAt > 0; }
  get canGoForward() { const l = pageEntries(); return entryAt >= 0 && entryAt < l.length - 1; }
  updateCurrentEntry(options) {
    need(arguments, 1, 'updateCurrentEntry', 'Navigation');
    const what = "Failed to execute 'updateCurrentEntry' on 'Navigation'", o = dictionary(options, what);
    const given = o.state;
    if (given === undefined && !('state' in o)) throw new TypeError(`${what}: Failed to read the 'state' property from 'NavigationUpdateCurrentEntryOptions': Required member is undefined.`);
    const from = currentOne();
    if (!from) throw error('InvalidStateError', `${what}: The document is not fully active or has no entries.`);
    N.navState(from.id, pack(given, [], "'updateCurrentEntry' on 'Navigation'"));
    N.fire(this, new NavigationCurrentEntryChangeEvent('currententrychange', { from }));
  }
  navigate(url, options = {}) {
    need(arguments, 1, 'navigate', 'Navigation');
    const what = "Failed to execute 'navigate' on 'Navigation'";
    url = usv(url);
    const o = dictionary(options, what), { info } = o, how = o.history === undefined ? 'auto' : oneOf(o.history, ['auto', 'push', 'replace'], what), given = o.state;
    const p = N.url(url, N.baseUrl());
    if (!p) return refused(error('SyntaxError', `${what}: Invalid URL '${url}'.`));
    if (p[PROTOCOL] === 'javascript:') return refused(error('NotSupportedError', `${what}: javascript: URLs are not supported.`));
    if (how === 'push' && N.navStage() & 4) return refused(error('NotSupportedError', `${what}: A "push" navigation was explicitly requested, but only a "replace" navigation is possible here.`));
    return goSomewhere(info, given, "'navigate' on 'Navigation'", (state) => N.navTo(p[HREF], how === 'auto' ? 0 : how === 'push' ? 1 : 2, state));
  }
  reload(options = {}) {
    const o = dictionary(options, "Failed to execute 'reload' on 'Navigation'"), { info } = o;
    return goSomewhere(info, o.state, "'reload' on 'Navigation'", (state) => { const c = currentOne(); N.go(0); if (state !== undefined && c && navs.event && interception(navs.event).phase === 'none') N.navState(dataOf(c).id, state); });
  }
  traverseTo(key, options = {}) {
    need(arguments, 1, 'traverseTo', 'Navigation');
    key = `${key}`;
    const { info } = dictionary(options, "Failed to execute 'traverseTo' on 'Navigation'");
    return traverseBy(() => key, info, 'traverseTo');
  }
  back(options = {}) {
    const { info } = dictionary(options, "Failed to execute 'back' on 'Navigation'");
    return traverseBy((l) => l[entryAt - 1]?.key, info, 'back');
  }
  forward(options = {}) {
    const { info } = dictionary(options, "Failed to execute 'forward' on 'Navigation'");
    return traverseBy((l) => l[entryAt + 1]?.key, info, 'forward');
  }
}
N.handlers(Navigation.prototype, ['navigate', 'navigatesuccess', 'navigateerror', 'currententrychange']);
exposeStrict('Navigation', Navigation);
const refused = (e) => ({ committed: Promise.reject(e), finished: ignored(Promise.reject(e)) });
const inactive = (what) => error('InvalidStateError', `Failed to execute '${what}' on 'Navigation': The document is not fully active.`);
const leavingNow = () => error('InvalidStateError', 'Cannot navigate while the document is being unloaded.');
const newTracker = (info, state) => { const t = { info, state, entry: null, committed: deferred(), finished: deferred() }; ignored(t.finished.promise); return t; };
function goSomewhere(info, given, what, f) {
  let packed;
  try { packed = given === undefined ? undefined : pack(given, [], what); } catch (e) { return refused(e); }
  const stage = N.navStage();
  if (!(stage & 1)) return refused(inactive('navigate'));
  if (stage & 2) return refused(leavingNow());
  const t = newTracker(info, packed), usable = !!currentOne();
  navs.upcoming = usable ? t : null;
  f(packed);
  if (usable && navs.upcoming === t) { navs.upcoming = null; return refused(abortError()); }
  return { committed: t.committed.promise, finished: t.finished.promise };
}
function traverseBy(which, info, what) {
  const stage = N.navStage(), l = pageEntries(), current = l[entryAt];
  if (!(stage & 1) || !current) return refused(inactive(what));
  if (stage & 2) return refused(leavingNow());
  const key = which(l);
  if (key === undefined) return refused(error('InvalidStateError', `Failed to execute '${what}' on 'Navigation': There is no such entry.`));
  if (key === current.key) return { committed: Promise.resolve(current), finished: Promise.resolve(current) };
  let t = navs.traversals.get(key);
  if (!t) {
    const e = l.find((e) => e.key === key);
    if (!e) return refused(error('InvalidStateError', `Failed to execute '${what}' on 'Navigation': Invalid key`));
    navs.traversals.set(key, t = newTracker(info, undefined));
    try { N.navGo(e.id); } catch (e) { navs.traversals.delete(key); return refused(e); }
  }
  return { committed: t.committed.promise, finished: t.finished.promise };
}
register('navigationObject', (make) => make ? global.navigation : navigationObject);
extend(global, onWindows({
  get navigation() { return navigationObject ??= new Navigation(SECRET); },
  set navigation(value) { Object.defineProperty(this ?? global, 'navigation', { value, writable: true, enumerable: true, configurable: true }); },
}));

