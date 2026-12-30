// ---- service workers -----------------------------------------------------

/** What the inside of a service worker needs. */
const service = {};
/** Asks the engine for something that is answered later. */
const waiting = new Map();
let asks = 0;
const ask = (f) => new Promise((yes, no) => { const n = ++asks; waiting.set(n, [yes, no]); f(n); });
{
  const registrations = new Map(), workers = new Map();

  let setState, readWorker;
  class ServiceWorker extends EventTarget {
    #id; #url; #state;
    static {
      setState = (w, s) => { w.#state = s; };
      readWorker = (next) => {
        const id = next();
        if (id === null) return null;
        const url = next(), state = next();
        let w = workers.get(id);
        if (!w) { w = new ServiceWorker(SECRET); w.#id = id; w.#url = url; w.#state = state; workers.set(id, w); }
        return w;
      };
    }
    constructor(key = 0) { secret(key); super(); }
    get scriptURL() { return this.#url; }
    get state() { return this.#state; }
    postMessage(message, options = undefined) {
      need(arguments, 1, 'postMessage', 'ServiceWorker');
      const how = "'postMessage' on 'ServiceWorker'";
      N.servicePost(this.#id, pack(message, transfers(options, how), how));
    }
  }
  N.handlers(ServiceWorker.prototype, ['statechange', 'error']);

  let preloadOf;
  class NavigationPreloadManager {
    #id;
    static { preloadOf = (id) => { const p = new NavigationPreloadManager(SECRET); p.#id = id; return p; }; }
    constructor(key = 0) { secret(key); }
    async enable() { return ask((n) => N.servicePreload(n, this.#id, true, undefined)); }
    async disable() { return ask((n) => N.servicePreload(n, this.#id, false, undefined)); }
    async setHeaderValue(value) {
      need(arguments, 1, 'setHeaderValue', 'NavigationPreloadManager');
      value = byteText(value);
      if (/[\0\r\n]/.test(value)) throw new TypeError("Failed to execute 'setHeaderValue' on 'NavigationPreloadManager': The string provided to setHeaderValue ('" + value + "') is not a valid HTTP header field value.");
      return ask((n) => N.servicePreload(n, this.#id, undefined, value));
    }
    async getState() { return ask((n) => N.servicePreload(n, this.#id, null, null)); }
  }

  let readRegistration, change;
  class ServiceWorkerRegistration extends EventTarget {
    #id; #scope; #via; #installing = null; #waiting = null; #active = null; #preload = null;
    static {
      service.idOf = (r) => r.#id;
      change = (id, next) => {
        const r = registrations.get(id);
        const via = next(), i = readWorker(next), w = readWorker(next), a = readWorker(next);
        if (r) { r.#via = via; r.#installing = i; r.#waiting = w; r.#active = a; }
      };
      readRegistration = (next) => {
        const id = next();
        if (id === null) return undefined;
        const scope = next();
        let r = registrations.get(id);
        if (!r) { r = new ServiceWorkerRegistration(SECRET); r.#id = id; r.#scope = scope; registrations.set(id, r); }
        change(id, next);
        return r;
      };
    }
    constructor(key = 0) { secret(key); super(); }
    get installing() { return this.#installing; }
    get waiting() { return this.#waiting; }
    get active() { return this.#active; }
    get navigationPreload() { return this.#preload ??= preloadOf(this.#id); }
    get scope() { return this.#scope; }
    get updateViaCache() { return this.#via; }
    async update() {
      const w = this.#installing ?? this.#waiting ?? this.#active;
      if (service.isParsing?.()) throw error('InvalidStateError', "Failed to execute 'update' on 'ServiceWorkerRegistration': The service worker is installing.");
      if (!w) throw error('InvalidStateError', "Failed to update a ServiceWorker: No newest worker.");
      return ask((n) => N.serviceUpdate(n, this.#id));
    }
    async unregister() { return ask((n) => N.serviceUnregister(n, this.#id)); }
  }
  N.handlers(ServiceWorkerRegistration.prototype, ['updatefound']);

  const url = (v, what, base, how) => {
    const p = N.url(usv(v), base), bad = (why) => { throw new TypeError(`${how}${why}`); };
    if (!p) bad(`The provided ${what} ('${v}') is not a valid URL.`);
    if (!/^https?:$/.test(p[PROTOCOL])) bad(`The URL protocol of the ${what} ('${p[HREF]}') is not supported.`);
    if (/%2f|%5c/i.test(p[PATHNAME])) bad(`The provided ${what} ('${p[HREF]}') includes a disallowed escape character.`);
    return p;
  };
  const bare = (p) => p[HREF].split('#')[0];
  let hear;
  class ServiceWorkerContainer extends EventTarget {
    #controller; #known = false; #ready = null; #queue = null; #began = false;
    static {
      hear = {
        controller(c, w, tell) { c.#controller = w; c.#known = true; if (tell) N.fire(c, new Event('controllerchange')); },
        message(c, w, list) {
          if (!c.#began && N.readyState() !== 'loading') c.#began = true;
          if (c.#began) return arrived(c, list, origin(), w);
          if (!c.#queue) { c.#queue = []; document.addEventListener('DOMContentLoaded', () => queueMicrotask(() => c.startMessages())); }
          c.#queue.push([w, list]);
        },
      };
    }
    constructor(key = 0) { secret(key); super(); }
    get controller() {
      if (!N.isSeated()) return null;
      if (!this.#known) { const l = N.serviceController(); let i = 0; this.#controller = readWorker(() => l[i++]); this.#known = true; }
      return this.#controller;
    }
    get ready() { try { return this.#ready ??= ask((n) => N.serviceReady(n)); } catch (e) { return Promise.reject(e); } }
    register(script, options = {}) {
      if (!arguments.length) return Promise.reject(new TypeError("Failed to execute 'register' on 'ServiceWorkerContainer': 1 argument required, but only 0 present."));
      return (async () => {
        const how = 'Failed to register a ServiceWorker: ', invalid = (k, v, t) => new TypeError(`Failed to execute 'register' on 'ServiceWorkerContainer': Failed to read the '${k}' property from 'RegistrationOptions': The provided value '${v}' is not a valid enum value of type ${t}.`);
        script = trustedText('TrustedScriptURL', script, 'ServiceWorkerContainer register');
        options ??= {};
        const scope = options.scope, type = options.type === undefined ? 'classic' : `${options.type}`, via = options.updateViaCache === undefined ? 'imports' : `${options.updateViaCache}`;
        if (!['classic', 'module'].includes(type)) throw invalid('type', type, 'WorkerType');
        if (!['imports', 'all', 'none'].includes(via)) throw invalid('updateViaCache', via, 'ServiceWorkerUpdateViaCache');
        const s = url(script, 'scriptURL', N.baseUrl(), how), p = url(scope === undefined ? './' : scope, 'scope', scope === undefined ? s[HREF] : N.baseUrl(), how);
        for (const [x, what] of [[s, 'scriptURL'], [p, 'scope']]) if (x[ORIGIN] !== origin()) throw error('SecurityError', `${how}The origin of the provided ${what} ('${x[ORIGIN]}') does not match the current origin ('${origin()}').`);
        return ask((n) => { if (!N.serviceRegister(n, bare(s), bare(p), type === 'module', via)) { waiting.get(n)[1](error('SecurityError', `${how}The provided scriptURL ('${s[HREF]}') violates the Content Security Policy.`)); waiting.delete(n); } });
      })();
    }
    async getRegistration(address = '') {
      const p = N.url(usv(address), N.baseUrl()), how = "Failed to get a ServiceWorkerRegistration: ";
      if (!p) throw new TypeError(`${how}The provided documentURL ('${address}') is not a valid URL.`);
      if (p[ORIGIN] !== origin()) throw error('SecurityError', `${how}The origin of the provided documentURL ('${p[ORIGIN]}') does not match the current origin ('${origin()}').`);
      return ask((n) => N.serviceFind(n, bare(p)));
    }
    async getRegistrations() { return ask((n) => N.serviceFind(n, null)); }
    startMessages() {
      this.#began = true;
      const l = this.#queue ?? [];
      this.#queue = null;
      for (const [w, list] of l) arrived(this, list, origin(), w);
    }
  }
  N.handlers(ServiceWorkerContainer.prototype, ['controllerchange', 'message', 'messageerror']);
  {
    // Setting the handler also lets the messages in.
    const d = Object.getOwnPropertyDescriptor(ServiceWorkerContainer.prototype, 'onmessage');
    extend(ServiceWorkerContainer.prototype, {
      get onmessage() { return Reflect.apply(d.get, this, []); },
      set onmessage(f) { Reflect.apply(d.set, this, [f]); this.startMessages(); },
    });
  }

  let container = null;
  register('service', (list) => {
    let i = 1;
    const next = () => list[i++];
    switch (list[0]) {
      case 'registration': { const id = next(); next(); if (registrations.has(id)) change(id, next); return; }
      case 'found': { const r = registrations.get(next()); if (r) N.fire(r, new Event('updatefound')); return; }
      case 'state': { const w = workers.get(next()); if (w) { setState(w, next()); N.fire(w, new Event('statechange')); } return; }
      case 'controller': { const tell = next(); if (container) hear.controller(container, readWorker(next), tell); return; }
      case 'go': return N.serviceGo(next());
      case 'message': {
        if (service.message) { service.message(list); return service.fired(); }
        const w = readWorker(next);
        hear.message(container ?? open(), w, list.slice(i));
        return;
      }
      case 'done': {
        const n = next(), w = waiting.get(n), kind = next();
        waiting.delete(n);
        if (!w) return;
        switch (kind) {
          case 'error': { const name = next(), text = next(); return w[1](name === 'TypeError' ? new TypeError(text) : error(name, text)); }
          case 'value': return w[0](next());
          case 'registration': return w[0](readRegistration(next));
          case 'registrations': { const l = []; for (let k = next(); k--;) l.push(readRegistration(next)); return w[0](l); }
          case 'preload': return w[0]({ enabled: next(), headerValue: next() });
          case 'answer': return w[0](i >= list.length ? undefined : list[i] === null ? null : list.slice(i));
        }
        return;
      }
      default: service[list[0]]?.(list);
    }
    return service.fired?.();
  });
  const open = () => container ??= new ServiceWorkerContainer(SECRET);
  askService = (request, body, sync, done) => {
    if (!N.serviceWatches()) return false;
    if (sync) { const l = N.serviceAskNow(request, body); done(l === null ? null : l.length ? l : undefined); return true; }
    const n = ++asks;
    waiting.set(n, [done]);
    if (N.serviceAsk(n, request, body)) return true;
    waiting.delete(n);
    return false;
  };
  Object.assign(service, { readWorker, readRegistration, ServiceWorker, ServiceWorkerRegistration });
  if (global.isSecureContext) {
    expose('ServiceWorker', ServiceWorker);
    expose('ServiceWorkerRegistration', ServiceWorkerRegistration);
    expose('ServiceWorkerContainer', ServiceWorkerContainer);
    expose('NavigationPreloadManager', NavigationPreloadManager);
    if (N.isPage()) {
      extend(Object.getPrototypeOf(navigator), {
        get serviceWorker() {
          if (this !== navigator) throw new TypeError('Illegal invocation');
          if (origin() === 'null') throw error('SecurityError', "Failed to read the 'serviceWorker' property from 'Navigator': Service worker is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.");
          return open();
        },
      });
    }
  }
}

/** Makes the global object that of a service worker. */
function serviceScope(WorkerGlobalScope, scope) {
  const own = N.serviceSelf();
  let at = 0, parsing = true;
  const next = () => own[at++], registration = service.readRegistration(next), self = service.readWorker(next);
  service.isParsing = () => parsing;
  setTimeout(() => { parsing = false; }, 0);
  class ServiceWorkerGlobalScope extends WorkerGlobalScope {}

  // Events that the worker lives for.
  const lives = new WeakMap();
  const settled = (s) => { if (!--s.pending && !s.active) s.end(); };
  const extend_ = (e, promise) => {
    const s = lives.get(e);
    if (!s || !s.active && !s.pending) throw error('InvalidStateError', "Failed to execute 'waitUntil' on 'ExtendableEvent': The event handler is already finished and no extend lifetime promises are outstanding.");
    s.pending++;
    // The count goes down after what the promise causes.
    const done = (bad) => () => { if (bad) s.ok = false; queueMicrotask(() => settled(s)); };
    Promise.resolve(promise).then(done(false), done(true));
  };
  class ExtendableEvent extends Event {
    constructor(type, init = undefined) { need(arguments, 1, 'constructor', 'ExtendableEvent'); super(type, init ?? {}); }
    waitUntil(promise) { need(arguments, 1, 'waitUntil', 'ExtendableEvent'); extend_(this, promise); }
  }
  class InstallEvent extends ExtendableEvent {
    constructor(type, init = undefined) { need(arguments, 1, 'constructor', 'InstallEvent'); super(type, init); }
  }
  let fetchState;
  class FetchEvent extends ExtendableEvent {
    #s;
    static { fetchState = (e) => e.#s; }
    constructor(type, init) {
      need(arguments, 2, 'constructor', 'FetchEvent');
      super(type, init);
      if (!(isA(init?.request, 'Request'))) throw new TypeError("Failed to construct 'FetchEvent': Failed to read the 'request' property from 'FetchEventInit': Required member is undefined.");
      this.#s = { request: init.request, clientId: init.clientId === undefined ? '' : `${init.clientId}`, resultingClientId: init.resultingClientId === undefined ? '' : `${init.resultingClientId}`, replacesClientId: init.replacesClientId === undefined ? '' : `${init.replacesClientId}`,
        preload: Promise.resolve(init.preloadResponse), handled: init.handled ?? new Promise(() => {}), answer: null };
    }
    get request() { return this.#s.request; }
    get preloadResponse() { return this.#s.preload; }
    get clientId() { return this.#s.clientId; }
    get resultingClientId() { return this.#s.resultingClientId; }
    get replacesClientId() { return this.#s.replacesClientId; }
    get handled() { return this.#s.handled; }
    respondWith(r) {
      need(arguments, 1, 'respondWith', 'FetchEvent');
      const s = lives.get(this), fail = (why) => { throw error('InvalidStateError', `Failed to execute 'respondWith' on 'FetchEvent': ${why}`); };
      if (!s?.active) fail('The event handler is already finished.');
      if (this.#s.answer) fail("The event has already been responded to.");
      const p = this.#s.answer = Promise.resolve(r);
      this.stopImmediatePropagation();
      extend_(this, p);
    }
  }
  class ExtendableMessageEvent extends ExtendableEvent {
    #i;
    constructor(type, init = undefined) {
      need(arguments, 1, 'constructor', 'ExtendableMessageEvent');
      super(type, init);
      const { data = null, origin = '', lastEventId = '', source = null, ports = [] } = init ?? {};
      if (source !== null && !(source instanceof Client || source instanceof service.ServiceWorker || source instanceof MessagePort)) throw new TypeError("Failed to construct 'ExtendableMessageEvent': Failed to read the 'source' property from 'ExtendableMessageEventInit': The provided value is not of type '(Client or MessagePort or ServiceWorker)'.");
      this.#i = { data, origin: usv(origin), lastEventId: `${lastEventId}`, source, ports: Object.freeze(sequence(ports)) };
    }
    get data() { return this.#i.data; }
    get origin() { return this.#i.origin; }
    get lastEventId() { return this.#i.lastEventId; }
    get source() { return this.#i.source; }
    get ports() { return this.#i.ports; }
  }

  // Those that come from elsewhere.
  const { event, str, flag, any, orNull, REQUIRED } = lazily(10);
  const bytesOf = (v) => new Uint8Array(typeof v === 'object' && v !== null && (N.kind(v) === 'buffer' || N.kind(v) === 'view') ? viewBytes(v) : encodeText(usv(v))).slice();
  const pushed = new WeakMap();
  class PushMessageData {
    constructor(key = 0) { secret(key); }
    arrayBuffer() { return pushed.get(this).slice().buffer; }
    blob() { return new Blob([pushed.get(this)]); }
    bytes() { return pushed.get(this).slice(); }
    json() { return JSON.parse(this.text()); }
    text() { return new TextDecoder().decode(pushed.get(this)); }
  }
  const pushData = (v) => { const d = new PushMessageData(SECRET); pushed.set(d, bytesOf(v)); return d; };
  const kindOf = (name) => (v) => { if (!isA(v, name) && !(v instanceof global[name])) throw new TypeError(`Failed to convert value to '${name}'.`); return v; };
  const cookies = (l) => Object.freeze(sequence(l).map((c) => { const { name, value } = dictionary(c, 'CookieListItem'), o = {}; if (name !== undefined) o.name = usv(name); if (value !== undefined) o.value = usv(value); return o; }));
  const respond = { respondWith(p) { need(arguments, 1, 'respondWith', 'ExtendableEvent'); if (!this.isTrusted) throw error('InvalidStateError', "Failed to execute 'respondWith': Cannot respond with data when the event is not trusted"); extend_(this, p); } };
  const ExtendableCookieChangeEvent = event('ExtendableCookieChangeEvent', [['changed', cookies, cookies([])], ['deleted', cookies, cookies([])]], ExtendableEvent);
  const SyncEvent = event('SyncEvent', [['lastChance', flag, false], ['tag', str, REQUIRED]], ExtendableEvent);
  event('PeriodicSyncEvent', [['tag', str, REQUIRED]], ExtendableEvent);
  event('PushEvent', [['data', pushData, null]], ExtendableEvent);
  event('PushSubscriptionChangeEvent', [['newSubscription', orNull(kindOf('PushSubscription')), null], ['oldSubscription', orNull(kindOf('PushSubscription')), null]], ExtendableEvent);
  event('NotificationEvent', [['action', str, ''], ['notification', kindOf('Notification'), REQUIRED]], ExtendableEvent);
  const BackgroundFetchEvent = event('BackgroundFetchEvent', [['registration', kindOf('BackgroundFetchRegistration'), REQUIRED]], ExtendableEvent);
  const BackgroundFetchUpdateUIEvent = event('BackgroundFetchUpdateUIEvent', [], BackgroundFetchEvent);
  Object.defineProperty(BackgroundFetchUpdateUIEvent, 'length', { value: 2, configurable: true });
  extend(BackgroundFetchUpdateUIEvent.prototype, { async updateUI(options = undefined) { throw error('InvalidStateError', 'ExtendableEvent is no longer active.'); } });
  extend(event('AbortPaymentEvent', [], ExtendableEvent).prototype, respond);
  extend(event('CanMakePaymentEvent', [['methodData', (l) => Object.freeze(sequence(l)), Object.freeze([])], ['modifiers', (l) => Object.freeze(sequence(l)), Object.freeze([])], ['paymentRequestOrigin', usv, ''], ['topOrigin', usv, '']], ExtendableEvent).prototype, respond);
  extend(event('PaymentRequestEvent', [['instrumentKey', str, ''], ['methodData', (l) => Object.freeze(sequence(l)), Object.freeze([])], ['modifiers', (l) => Object.freeze(sequence(l)), Object.freeze([])], ['paymentOptions', orNull(any), null], ['paymentRequestId', str, ''], ['paymentRequestOrigin', usv, ''], ['shippingOptions', orNull((l) => Object.freeze(sequence(l))), null], ['topOrigin', usv, ''], ['total', any, null]], ExtendableEvent).prototype, {
    ...respond, async changePaymentMethod() { throw error('InvalidStateError', 'The event is not trusted.'); }, async changeShippingAddress() { throw error('InvalidStateError', 'The event is not trusted.'); }, async changeShippingOption() { throw error('InvalidStateError', 'The event is not trusted.'); }, async openWindow() { throw error('InvalidAccessError', 'Not allowed to open a window.'); },
  });
  service.event = ([, id, kind, a, b]) => {
    if (kind === 'sync') run(new SyncEvent('sync', { tag: a }), (ok) => {
      const n = service.idOf(registration), l = JSON.parse(N.serviceKept(n, 'sync') ?? '[]');
      if (ok) N.serviceKept(n, 'sync', JSON.stringify(l.filter((t) => t !== a)));
      N.serviceDone(id, ok);
    });
    else run(new ExtendableCookieChangeEvent('cookiechange', b === null ? { deleted: [{ name: a }] } : { changed: [{ name: a, value: b }] }), (ok) => N.serviceDone(id, ok));
  };

  let readClient;
  class Client {
    #c;
    static {
      readClient = (next) => {
        const id = next();
        if (id === null) return null;
        const c = { id, url: next(), type: next(), frame: next(), focused: next(), ancestors: [] };
        for (let n = next(); n--;) c.ancestors.push(next());
        const x = new (c.type === 'window' ? WindowClient : Client)(SECRET);
        x.#c = c;
        return x;
      };
    }
    constructor(key = 0) { secret(key); }
    get url() { return this.#c.url; }
    get frameType() { return this.#c.frame; }
    get id() { return this.#c.id; }
    get type() { return this.#c.type; }
    get lifecycleState() { return 'active'; }
    postMessage(message, options = undefined) {
      need(arguments, 1, 'postMessage', 'Client');
      const how = "'postMessage' on 'Client'";
      N.serviceSay(this.#c.id, pack(message, transfers(options, how), how));
    }
    static of(c) { return c.#c; }
  }
  const clientOf = Client.of;
  delete Client.of;
  class WindowClient extends Client {
    get visibilityState() { return 'visible'; }
    get focused() { return clientOf(this).focused; }
    get ancestorOrigins() { return Object.freeze(clientOf(this).ancestors); }
    async focus() { throw error('InvalidAccessError', 'Not allowed to focus a window.'); }
    async navigate(url) {
      need(arguments, 1, 'navigate', 'WindowClient');
      const p = N.url(usv(url), N.baseUrl());
      if (!p) throw new TypeError(`'${url}' is not a valid URL.`);
      if (p[HREF] === 'about:blank') throw new TypeError("'about:blank' cannot be navigated.");
      if (!isMine(this)) throw new TypeError('This service worker is not the client\'s active service worker.');
      const id = await ask((n) => N.serviceNavigate(n, clientOf(this).id, p[HREF]));
      const l = id === null ? null : N.serviceClient(id);
      return l ? read(l) : null;
    }
  }
  const isMine = (c) => N.serviceClients(false, 'all').some((l) => l[0] === c.id);
  const read = (l) => { let i = 0; return readClient(() => l[i++]); };
  class Clients {
    constructor(key = 0) { secret(key); }
    async get(id) { need(arguments, 1, 'get', 'Clients'); const l = N.serviceClient(`${id}`); return l ? read(l) : undefined; }
    async matchAll(options = undefined) {
      const type = options?.type === undefined ? 'window' : `${options.type}`;
      if (!['window', 'worker', 'sharedworker', 'all'].includes(type)) throw new TypeError(`Failed to execute 'matchAll' on 'Clients': Failed to read the 'type' property from 'ClientQueryOptions': The provided value '${type}' is not a valid enum value of type ClientType.`);
      return Object.freeze(N.serviceClients(!!options?.includeUncontrolled, type).map(read));
    }
    async openWindow(url) {
      need(arguments, 1, 'openWindow', 'Clients');
      const p = N.url(usv(url), N.baseUrl());
      if (!p) throw new TypeError(`'${url}' is not a valid URL.`);
      if (p[HREF].startsWith('about:')) throw new TypeError(`'${p[HREF]}' cannot be opened.`);
      throw error('InvalidAccessError', 'Not allowed to open a window.');
    }
    async claim() { if (!N.serviceClaim()) throw error('InvalidStateError', 'Only the active worker can claim clients.'); }
  }
  const clients = new Clients(SECRET);

  /** Sends an event out and calls back when nothing keeps it alive. */
  const run = (e, end, after = undefined) => {
    const s = { active: true, pending: 1, ok: true, end: () => end(s.ok) };
    lives.set(e, s);
    fired = [e, () => { s.active = false; after?.(s); queueMicrotask(() => settled(s)); }];
  };
  let fired = null;
  register('serviceFired', () => { const f = fired[1]; fired = null; f(); });
  service.fired = () => fired?.[0];
  Object.assign(service, {
    install(l) { run(new InstallEvent('install'), (ok) => N.serviceDone(l[1], ok)); },
    activate(l) { run(new ExtendableEvent('activate'), (ok) => N.serviceDone(l[1], ok)); },
    message(l) {
      let i = 3, kind = 'message', init;
      const source = l[2] ? service.readWorker(() => l[i++]) : readClient(() => l[i++]), packed = l.slice(i);
      try {
        const [data, moved] = unpack(packed);
        init = { data, ports: moved.filter((x) => x instanceof MessagePort) };
      } catch { kind = 'messageerror'; init = {}; }
      run(new ExtendableMessageEvent(kind, { ...init, origin: origin(), source }), (ok) => N.serviceDone(l[1], ok));
    },
    fetch(l) {
      const [, id, clientId, resultingClientId, preload, header, body, ...packed] = l;
      const request = unpackRequest(packed, body && body.byteLength ? new Uint8Array(body) : null), navigation = request.mode === 'navigate';
      let handled, broken, early;
      const done = new Promise((yes, no) => { handled = yes; broken = no; });
      done.catch(() => {});
      if (preload && navigation && request.method === 'GET') {
        early = new Promise((yes, no) => {
          const h = [...headerList(request.headers), ['service-worker-navigation-preload', header, 'Service-Worker-Navigation-Preload']];
          load({ parts: requestState(request).parts, method: 'GET', headers: h, body: null, mode: 'navigate', credentials: 'include', redirect: 'manual', cache: request.cache, referrer: request.referrer, policy: request.referrerPolicy || undefined }, (err, x) => { if (err) no(new TypeError('The service worker navigation preload request failed.')); else yes(madeOf(x)); });
        });
        early.catch(() => {});
      }
      const e = new FetchEvent('fetch', { request, clientId, resultingClientId, preloadResponse: early, handled: done, cancelable: true });
      const fail = () => { N.serviceAnswer(id, undefined); broken(new TypeError('The response could not be used.')); };
      run(e, (ok) => N.serviceDone(id, ok), (s) => {
      const { answer } = fetchState(e);
      if (!answer) { if (e.defaultPrevented) fail(); else { N.serviceAnswer(id, null); handled(); } return; }
      const no = (why) => { N.log('error', `The FetchEvent for "${request.url}" resulted in a network error response: ${why}`); fail(); };
      // The worker has to go on until the answer is there.
      s.pending++;
      answer.then(async (r) => {
        if (!isA(r, 'Response')) return no("an object that was not a Response was passed to respondWith().");
        if (r.type === 'error') return no('the promise was resolved with an error response object.');
        if (r.type === 'opaque' && request.mode !== 'no-cors') return no(`an "opaque" response was used for a request whose type is not no-cors`);
        if (r.type === 'opaqueredirect' && request.redirect !== 'manual') return no('an "opaqueredirect" type response was used for a request whose redirect mode is not "manual".');
        if (r.type === 'cors' && request.mode === 'same-origin') return no('a "cors" type response was used for a request whose mode is "same-origin".');
        if (r.redirected && request.redirect !== 'follow') return no('a redirected response was used for a request whose redirect mode is not "follow".');
        const b = bodies.get(r);
        if (isTaken(b)) return no('a Response whose "bodyUsed" is "true" cannot be used to respond to a request.');
        let bytes = b.bytes;
        try { if (b.stream) ({ bytes } = await consume(r, 'respondWith')); else if (bytes !== null) b.used = true; } catch { return no('its body could not be read.'); }
        N.serviceAnswer(id, packResponse(r, bytes));
        handled();
      }, () => no('the promise was rejected.')).finally(() => settled(s));
      });
    },
  });

  N.reduce([...IN_WORKERS.filter((n) => !/^(Worker|XMLHttpRequest.*|FileReaderSync|FileSystemSyncAccessHandle|CropTarget|RestrictionTarget)$/.test(n)), 'ServiceWorker', 'ServiceWorkerRegistration', 'ServiceWorkerContainer', 'NavigationPreloadManager'], ServiceWorkerGlobalScope.prototype);
  delete URL.createObjectURL; delete URL.revokeObjectURL;
  N.handlers(global, ['activate', 'fetch', 'install', 'message', 'messageerror', 'notificationclick', 'notificationclose', 'push', 'pushsubscriptionchange', 'sync', 'periodicsync', 'backgroundfetchabort', 'backgroundfetchclick', 'backgroundfetchfail', 'backgroundfetchsuccess', 'canmakepayment', 'paymentrequest', 'cookiechange']);
  extend(global, {
    get clients() { return clients; }, get registration() { return registration; }, get serviceWorker() { return self; },
    async skipWaiting() { N.serviceSkip(); }, get cookieStore() { return platformPart().cookieStore; },
  });
  for (let p = global; p; p = Object.getPrototypeOf(p)) N.lock(p);
  for (const [n, c] of Object.entries({ ServiceWorkerGlobalScope, ExtendableEvent, InstallEvent, FetchEvent, ExtendableMessageEvent, PushMessageData, Client, WindowClient, Clients })) expose(n, c);
}
