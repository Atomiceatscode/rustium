// ---- the inside of an audio worklet --------------------------------------

/** What the global object of a worklet has besides the language. */
const IN_WORKLETS = `AbortController AbortSignal AggregateError Array ArrayBuffer AsyncDisposableStack Atomics BigInt BigInt64Array BigUint64Array Boolean
ByteLengthQueuingStrategy CountQueuingStrategy CustomEvent DOMException DataView Date DisposableStack Error ErrorEvent EvalError Event EventTarget FinalizationRegistry Float16Array Float32Array
Float64Array Function Infinity Int16Array Int32Array Int8Array Intl Iterator JSON Map Math MessageEvent MessagePort NaN Number Object Promise PromiseRejectionEvent
Proxy QuotaExceededError RangeError ReadableByteStreamController ReadableStream ReadableStreamBYOBReader ReadableStreamBYOBRequest ReadableStreamDefaultController ReadableStreamDefaultReader
ReferenceError Reflect RegExp Set String SuppressedError Symbol SyntaxError Temporal TextDecoder TextEncoder TransformStream TransformStreamDefaultController TypeError URIError
URL URLSearchParams Uint16Array Uint32Array Uint8Array Uint8ClampedArray WeakMap WeakRef WeakSet WebAssembly WritableStream WritableStreamDefaultController WritableStreamDefaultWriter
console decodeURI decodeURIComponent encodeURI encodeURIComponent escape eval globalThis isFinite isNaN parseFloat parseInt undefined unescape`.split(/\s+/);

register('workletScope', (sampleRate, portId, renderQuantumSize) => {
  const { Float32Array } = global, processors = new Map(), nodes = new Map();
  let frame = -1, pending = null;
  N.portTake(portId);
  const port = new MessagePort(SECRET, portId), now = () => frame < 0 ? N.audio(['now'])[0] : frame;
  class WorkletGlobalScope extends EventTarget { constructor(key = 0) { secret(key); super(); } }
  class AudioWorkletGlobalScope extends WorkletGlobalScope {}
  class AudioWorkletProcessor {
    #port;
    constructor() { if (!pending) throw new TypeError('Illegal invocation'); this.#port = pending.port; pending = null; }
    get port() { return this.#port; }
  }
  N.reduce(IN_WORKLETS, AudioWorkletGlobalScope.prototype);
  expose('WorkletGlobalScope', WorkletGlobalScope); expose('AudioWorkletGlobalScope', AudioWorkletGlobalScope); expose('AudioWorkletProcessor', AudioWorkletProcessor);
  const how = "Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope'", MOST = 3.4028234663852886e38;
  const isConstructor = (f) => { try { Reflect.construct(Object, [], f); return callable(f); } catch { return false; } };
  const float = (v) => { v = Math.fround(+v); if (!isFinite(v)) throw new TypeError(`${how}: The provided float value is non-finite.`); return v; };
  extend(global, {
    get currentFrame() { return now(); }, get currentTime() { return now() / sampleRate; }, get sampleRate() { return sampleRate; }, get renderQuantumSize() { return renderQuantumSize; }, get port() { return port; },
    registerProcessor(name, processorCtor) {
      need(arguments, 2, 'registerProcessor', 'AudioWorkletGlobalScope');
      name = `${name}`;
      if (!callable(processorCtor)) throw new TypeError(`${how}: parameter 2 is not of type 'Function'.`);
      if (name === '') throw error('NotSupportedError', `${how}: The processor name cannot be empty.`);
      if (processors.has(name)) throw error('NotSupportedError', `${how}: An AudioWorkletProcessor with name:"${name}" is already registered.`);
      if (!isConstructor(processorCtor)) throw new TypeError(`${how}: The provided class definition of "${name}" AudioWorkletProcessor is invalid.`);
      const proto = processorCtor.prototype;
      if (proto === null || typeof proto !== 'object' && !callable(proto)) throw new TypeError(`${how}: The 'prototype' property of the constructor "${name}" is not an object.`);
      const all = [], given = processorCtor.parameterDescriptors;
      if (given !== undefined) for (const d of sequence(given)) {
        const o = d ?? {};
        if (typeof o !== 'object' && !callable(o)) throw new TypeError(`${how}: The provided value is not of type 'AudioParamDescriptor'.`);
        const { automationRate = 'a-rate', defaultValue = 0, maxValue = MOST, minValue = -MOST } = o;
        if (!['a-rate', 'k-rate'].includes(`${automationRate}`)) throw new TypeError(`${how}: The provided value '${automationRate}' is not a valid enum value of type AutomationRate.`);
        if (o.name === undefined) throw new TypeError(`${how}: Failed to read the 'name' property from 'AudioParamDescriptor': Required member is undefined.`);
        const one = [`${o.name}`, float(defaultValue), float(minValue), float(maxValue), `${automationRate}` === 'a-rate'];
        if (all.some((p) => p[0] === one[0])) throw error('NotSupportedError', `${how}: Found a duplicate name "${one[0]}" in parameterDescriptors() from the AudioWorkletProcessor definition of "${name}".`);
        if (!(one[1] >= one[2] && one[1] <= one[3])) throw error('InvalidStateError', `${how}: The defaultValue provided (${one[1]}) is outside the range [${one[2]}, ${one[3]}].`);
        all.push(one);
      }
      processors.set(name, { ctor: processorCtor, params: all });
      N.audio(['tell', 'registered', name, ...all.flat()]);
    },
  });
  register('workletAdd', (number, url) => {
    N.importModule(url).then(() => N.audio(['tell', 'module', number, false]), (e) => {
      const failed = e instanceof TypeError && /^Failed to fetch/.test(e.message);
      if (failed) { N.audio(['tell', 'module', number, 'load']); return; }
      // Errors of a script that runs concern nobody else.
      if (!(e instanceof SyntaxError)) { N.report(e); N.audio(['tell', 'module', number, false]); return; }
      N.audio(['tell', 'module', number, 'SyntaxError', e.message]);
    });
  });
  register('workletMake', (node, [name], list, id) => {
    N.portTake(id);
    const p = processors.get(name), port = new MessagePort(SECRET, id);
    const fail = (e) => { N.report(e); N.audio(['tell', 'broken', node, ...N.errorInfo(e)]); };
    try {
      const [options] = unpack(list);
      pending = { port };
      const o = new p.ctor(options);
      pending = null;
      nodes.set(node, { o, params: p.params, spent: false });
    } catch (e) { pending = null; fail(e); nodes.set(node, null); }
  });
  register('workletRun', (node, now, sizes, data) => {
    frame = now;
    const n = nodes.get(node);
    if (n === undefined) return undefined;
    if (n === null) return null;
    let at = 0, k = 2;
    const quantum = sizes[0];
    const freeze = Object.freeze, take = (size) => { const l = new Float32Array(data.slice(at, at + size * 4)); at += size * 4; return l; };
    const inputs = [], outputs = [], all = [true], params = {};
    for (let i = sizes[1]; i > 0; i--) { const l = []; for (let c = sizes[k++]; c > 0; c--) l.push(take(quantum)); inputs.push(freeze(l)); }
    for (let i = sizes[k++]; i > 0; i--) { const l = []; for (let c = sizes[k++]; c > 0; c--) { const a = new Float32Array(quantum); l.push(a); all.push(a); } outputs.push(freeze(l)); }
    for (const [name] of n.params) params[name] = take(sizes[k++]);
    try {
      const f = n.o.process;
      if (!callable(f)) throw new TypeError("The 'process' property of an AudioWorkletProcessor is not a function.");
      all[0] = !!Reflect.apply(f, n.o, [freeze(inputs), freeze(outputs), params]);
      return all;
    } catch (e) {
      nodes.set(node, null);
      N.report(e); N.audio(['tell', 'broken', node, ...N.errorInfo(e)]);
      return null;
    } finally { frame = -1; }
  });
});

// ---- the inside of a paint worklet ---------------------------------------

register('paintScope', (ratio) => {
  const painters = new Map(), { OffscreenCanvasRenderingContext2D: Usual } = global, broken = new Set();
  class WorkletGlobalScope { constructor(key = 0) { secret(key); } }
  class PaintWorkletGlobalScope extends WorkletGlobalScope {}
  class PaintSize { #w; #h; constructor(key = 0, w, h) { secret(key); this.#w = w; this.#h = h; } get width() { return this.#w; } get height() { return this.#h; } }
  class PaintRenderingContext2D { constructor(key = 0) { secret(key); } }
  const own = PaintRenderingContext2D.prototype, usual = Usual.prototype, scales = new WeakMap();
  const NOT = /^(constructor|canvas|getImageData|putImageData|createImageData|measureText|fillText|strokeText|font.*|text.*|direction|letterSpacing|wordSpacing|lang|getContextAttributes|drawFocusIfNeeded|commit|isContextLost)$/;
  for (const k of Reflect.ownKeys(usual)) if (typeof k !== 'string' || !NOT.test(k)) { const d = Object.getOwnPropertyDescriptor(usual, k); if (typeof k === 'string') Object.defineProperty(own, k, d); }
  // Places are in pixels of the style, of which the screen can have more.
  const { setTransform, transform, reset, getTransform, drawImage, createPattern } = usual;
  const base = (c) => { const k = scales.get(c); Reflect.apply(setTransform, c, [k, 0, 0, k, 0, 0]); };
  const drawable = (i) => {
    if (typedState.get(i)?.op !== 'image') return i;
    const t = cssTokens(typedState.get(i).text)?.[0], url = t?.t === 'url' ? t.raw.slice(4, -1).trim() : t?.items?.map((x) => x.raw).join('').trim().slice(1, -1);
    const b = url && N.pageImage(url);
    if (!b) throw error('InvalidStateError', 'The image is not loaded.');
    return b;
  };
  extend(own, {
    setTransform(...a) {
      base(this);
      if (a.length === 0) return;
      if (a.length < 6) { const m = DOMMatrixReadOnly.fromMatrix(a[0]); a = [m.a, m.b, m.c, m.d, m.e, m.f]; }
      Reflect.apply(transform, this, a);
    },
    resetTransform() { base(this); },
    getTransform() { const k = 1 / scales.get(this); return new DOMMatrix([k, 0, 0, k, 0, 0]).multiply(Reflect.apply(getTransform, this, [])); },
    reset() { Reflect.apply(reset, this, []); base(this); },
    drawImage(image, ...a) { return Reflect.apply(drawImage, this, [drawable(image), ...a]); },
    createPattern(image, repetition) { return Reflect.apply(createPattern, this, [drawable(image), repetition]); },
  });
  N.reduce([...IN_WORKLETS, 'Path2D', 'CanvasGradient', 'CanvasPattern', 'ImageBitmap', 'DOMMatrix', 'DOMMatrixReadOnly', 'DOMPoint', 'DOMPointReadOnly', 'StylePropertyMapReadOnly', ...Object.getOwnPropertyNames(global).filter((n) => /^CSS[A-Z]\w*(Value|Array|Component)$|^CSS(Translate|Rotate|Scale|Skew|SkewX|SkewY|Perspective|Math\w+)$/.test(n))], PaintWorkletGlobalScope.prototype);
  expose('WorkletGlobalScope', WorkletGlobalScope); expose('PaintWorkletGlobalScope', PaintWorkletGlobalScope); expose('PaintRenderingContext2D', PaintRenderingContext2D); expose('PaintSize', PaintSize);
  const how = "Failed to execute 'registerPaint' on 'PaintWorkletGlobalScope'";
  const isConstructor = (f) => { try { Reflect.construct(Object, [], f); return callable(f); } catch { return false; } };
  const names = (v) => v === undefined ? [] : sequence(v).map(String);
  extend(global, {
    get devicePixelRatio() { return ratio; },
    registerPaint(name, paintCtor) {
      need(arguments, 2, 'registerPaint', 'PaintWorkletGlobalScope');
      name = `${name}`;
      if (name === '') throw new TypeError(`${how}: The empty string is not a valid name.`);
      if (!callable(paintCtor)) throw new TypeError(`${how}: parameter 2 is not of type 'Function'.`);
      if (painters.has(name)) throw error('InvalidModificationError', `${how}: A class with name:'${name}' is already registered.`);
      const read = () => {
        const known = (n) => n.startsWith('--') ? n.length > 2 : N.supports(n, 'initial');
        const props = names(paintCtor.inputProperties).map((n) => n.startsWith('--') ? n : n.toLowerCase()).filter(known), args = names(paintCtor.inputArguments);
        for (const a of args) if (!N.isSyntax(a)) throw new TypeError(`${how}: Invalid argument types.`);
        return [props, args];
      };
      const [props, args] = read(), options = paintCtor.contextOptions;
      if (options !== undefined && options !== null && typeof options !== 'object' && !callable(options)) throw new TypeError(`${how}: The provided value is not of type 'PaintRenderingContext2DSettings'.`);
      const alpha = options?.alpha === undefined ? true : !!options.alpha;
      if (!isConstructor(paintCtor)) throw new TypeError(`${how}: The 'paintCtor' object is not a constructor.`);
      const proto = paintCtor.prototype;
      if (proto === null || typeof proto !== 'object' && !callable(proto)) throw new TypeError(`${how}: The 'prototype' object on the class is not an object.`);
      const paint = proto.paint;
      if (!callable(paint)) throw new TypeError(`${how}: The 'paint' property on the prototype is not a function.`);
      const p = { ctor: paintCtor, paint, props, args, alpha, o: null, bad: false };
      painters.set(name, p);
      // More than one world may get the script; they all have to agree.
      try { p.bad = JSON.stringify(read()) !== JSON.stringify([props, args]); } catch { p.bad = true; }
      N.paintTell(['painter', name, ...props]);
    },
  });
  register('paintAdd', (number, url) => {
    N.importModule(url).then(() => N.paintTell(['module', number, false]), (e) => {
      if (e instanceof TypeError && /^Failed to fetch/.test(e.message)) { N.paintTell(['module', number, 'load']); return; }
      if (!(e instanceof SyntaxError)) { N.report(e); N.paintTell(['module', number, false]); return; }
      N.paintTell(['module', number, 'SyntaxError', e.message]);
    });
  });
  const LIKE = { image: 'background-image', number: 'width', transform: 'transform' };
  const valuesOf = (name, [kind, ...l]) => l.map((t) => kind === 'ident' ? new CSSKeywordValue(solid(cssTokens(t))[0].name) : kind === 'any' ? readUnparsed(cssTokens(t)) : LIKE[kind] ? readStyleValue(LIKE[kind], t) : opaqueValue(name, t));
  register('paintRun', (name, w, h, scale, given, values) => {
    const p = painters.get(name);
    if (!p || p.bad) return null;
    // Arguments that nobody asked for do no harm; those that are missing do.
    const args = [];
    if (given.length < p.args.length) return null;
    for (let i = 0; i < p.args.length; i++) {
      const v = N.paintArgument(p.args[i], given[i]);
      if (!v) return null;
      args.push(...valuesOf('', v));
    }
    if (p.o === null) try { p.o = new p.ctor(); } catch (e) { p.bad = true; throw e; }
    const all = new Map(values.map((v) => [v[0], v]));
    const map = new StylePropertyMapReadOnly(SECRET, { text: (n) => all.has(n) ? all.get(n)[1] || ' ' : '', names: () => [...all.keys()], items: (n) => { const v = all.get(n); return v.length > 2 ? valuesOf(n, v.slice(2)) : n.startsWith('--') ? [readUnparsed(cssTokens(v[1]))] : null; } });
    const c = N.context2d(null, !p.alpha, Math.max(1, Math.min(8192, Math.round(w * scale))), Math.max(1, Math.min(8192, Math.round(h * scale))));
    Object.setPrototypeOf(c, own);
    scales.set(c, scale);
    base(c);
    Reflect.apply(p.paint, p.o, [c, new PaintSize(SECRET, w, h), map, args]);
    return c;
  });
});

// ---- parts that run when they are needed ---------------------------------

const partsRun = [], shared = { Object, Reflect, Map, WeakMap, TypeError, Promise, Event, setTimeout, secret, SECRET, expose, exposeStrict, extend, error, need, dictionary, call, isView: ArrayBuffer.isView,
  targetRanges, File, fileAt, setFiles: (e, l) => setFiles(e, newFileList(l)), copies, blobBytes, encodeText, viewBytes, inBucket, WritableStream: global.WritableStream, filesPart: () => filesPart(), windowOnly: (t) => windowOnly(t ?? global),
  newFactory: (b) => lazily(23).newFactory(b), newCaches: (b) => newCaches(b),
  Blob, EventTarget, Set, clearTimeout, timing: { PerformanceEntry }, timedCall, streamLists, trackOf, watchTrack, watchStream, captureSinks,
  Date, Number, String, Array, Math, RegExp, AbortSignal, AbortController, JSON, WeakSet, RangeError, SyntaxError, DOMException, Symbol, Uint8Array, BigInt, queueMicrotask, pairs, single, constants, navigator, clipboard: CLIPBOARD, newId, clone,
  isElement: (o, name) => o instanceof cls(name), baseURL: () => N.isPage() ? global.document.baseURI : pageParts()[0], atob, btoa, get DOMParser() { return cls('DOMParser'); }, isMedia: N.isPage() && isMedia,
  abortSignal, signalState, setSignal, sequence, usv, URL, origin, pageParts, isPage: N.isPage(), consent, askFor, permissionsSeen,
  canvasOf, contextOf, isTaken: (c) => taken.has(c) || goneCanvases.has(c), offscreen, OffscreenCanvas, ImageData, isA, imageBytes: plainBytes, ImageBitmap: global.ImageBitmap,
  // Everything after the parts before `makers.js` needs is here.
  agents, nearby, MediaStream, MessagePort, natives: T, TextDecoder, callable, cls, has, isFinite, mail, media, newNames, register, viewName, makers: () => lazily(10), classes: (n) => ({ EventTarget, Event, DOMException, PerformanceEntry })[n] ?? (n === 'Screen' ? Screen : global[n]), DataView, ArrayBuffer, Float32Array, Float64Array, parseInt, Intl: global.Intl, isA, HREF, ORIGIN, PROTOCOL, HOSTNAME,
  ReadableStream: global.ReadableStream, streams, socketAddress, Request: global.Request, requestState, bodies, headerList, errand, newHeaders, Headers: global.Headers, load, QuotaExceededError: global.QuotaExceededError, uuid, screenStates, DOMRect: global.DOMRect, DOMPointReadOnly: global.DOMPointReadOnly, Element: global.Element,
  DOMRectReadOnly: global.DOMRectReadOnly, moves, frames, canvasAlpha: (c) => !contextOf.get(c)?.opaque, performance, setInterval, clearInterval, makeTrack, isCapturing, tellFrame: newFrame, endTrack, muteTrack, newMediaStream: nameStream, putTrack: addTo, dropTrack: takeFrom, pack, unpack, transfers, portTalk, workerPort, through: () => throughPart() };
function lazily(i) { return partsRun[i] ??= N.part(i)(N, global, shared); }
register('part', lazily);
if (N.isPage() && global.isSecureContext) extend(global.CSS, { get paintWorklet() { return lazily(22).paintWorklet; } });
const isNavigator = (o) => { if (o !== navigator) throw new TypeError('Illegal invocation'); };
const platformPart = () => lazily(2), devicePart = () => lazily(3), notePart = () => lazily(4), vitalsPart = () => lazily(6), filesPart = () => lazily(7), portsPart = () => lazily(11), wirePart = () => lazily(12), offersPart = () => lazily(13), codecsPart = () => lazily(14), floatPart = () => lazily(15), keysPart = () => lazily(16), callsPart = () => lazily(17), throughPart = () => lazily(18), gpuPart = () => lazily(19), carryPart = () => lazily(20);
register('pickFor', (e) => { filesPart().pickFor(e).catch((e) => reportError(e)); });
if (global.isSecureContext) {
  extend(Navigator.prototype, { get gpu() { isNavigator(this); return gpuPart().gpu; } });
  extend(Navigator.prototype, { get storageBuckets() { isNavigator(this); return filesPart().buckets; } });
  if (N.isPage()) extend(global, {
    showDirectoryPicker(options = undefined) { return filesPart().showDirectoryPicker(this, options); },
    showOpenFilePicker(options = undefined) { return filesPart().showOpenFilePicker(this, options); },
    showSaveFilePicker(options = undefined) { return filesPart().showSaveFilePicker(this, options); },
  });
  extend(Navigator.prototype, { get locks() { isNavigator(this); return platformPart().locks; }, get storage() { isNavigator(this); return platformPart().storage; }, get webkitTemporaryStorage() { isNavigator(this); return platformPart().quota; }, get webkitPersistentStorage() { isNavigator(this); return platformPart().quota; }, get userAgentData() { isNavigator(this); return platformPart().userAgentData; } });
  if (N.isPage() || N.serviceSelf()[0] === null) extend(Navigator.prototype, { get usb() { isNavigator(this); return portsPart().usb; }, get serial() { isNavigator(this); return portsPart().serial; } });
  if (N.isPage() || N.serviceSelf()[0] !== null) extend(Navigator.prototype, { get hid() { isNavigator(this); return portsPart().hid; } });
  for (const n of ['pushManager', 'sync', 'periodicSync', 'backgroundFetch', 'cookies', 'paymentManager']) extend(service.ServiceWorkerRegistration.prototype, { get [n]() { return portsPart().manager(this, service.idOf(this), n); } });
  if (N.isPage()) extend(global, { get cookieStore() { windowOnly(this ?? global); return platformPart().cookieStore; } });
}
extend(Navigator.prototype, { get mediaCapabilities() { isNavigator(this); return platformPart().mediaCapabilities; }, get permissions() { isNavigator(this); return PERMISSIONS; } });
replaceable('scheduler', () => platformPart().scheduler);
HOME.when = (t, type, options) => lazily(5).when(t, type, options);
extend(EventTarget.prototype, { when(type, options = undefined) {
  const t = this ?? global, home = t === global ? HOME : typeof t === 'object' && t.window === t ? homeOf(t.EventTarget.prototype) : t instanceof EventTarget ? HOME : isA(t, 'EventTarget') ? homeOf(t) : null;
  if (!home) throw new TypeError('Illegal invocation');
  need(arguments, 1, 'when', 'EventTarget');
  return home.when(t, `${type}`, options);
} });
Object.defineProperty(EventTarget.prototype.when, 'length', { value: 1, configurable: true });
if (N.isPage()) {
  /** Attributes and methods that a part has. */
  const lend = (target, names, check) => { for (const n of names) extend(target, { get [n]() { check(this); return devicePart()[n]; } }); };
  const offer = (target, names, check) => { for (const n of names) extend(target, { get [n]() { check(this); return offersPart()[n]; } }); };
  offer(global, ['launchQueue', 'crashReport', 'styleMedia'], (t) => windowOnly(t ?? global));
  replaceable('viewport', () => offersPart().viewport);
  offer(Navigator.prototype, ['windowControlsOverlay'], isNavigator);
  if (global.isSecureContext) extend(global, { get documentPictureInPicture() { windowOnly(this ?? global); return floatPart().documents; } });
  {
    // What pages find of the browser itself, from its times as a shop for apps.
    const timing = () => { const t = performance.timing, s = (v) => v ? v / 1000 : 0; return { requestTime: s(t.requestStart || t.fetchStart), startLoadTime: s(t.fetchStart), commitLoadTime: s(t.responseStart), finishDocumentLoadTime: s(t.domContentLoadedEventEnd), finishLoadTime: s(t.loadEventEnd), firstPaintTime: s(t.responseEnd), firstPaintAfterLoadTime: 0, navigationType: 'Other', wasFetchedViaSpdy: false, wasNpnNegotiated: false, npnNegotiatedProtocol: 'unknown', wasAlternateProtocolAvailable: false, connectionInfo: 'http/1.1' }; };
    const values = (l) => Object.fromEntries(l.map((n) => [n.toUpperCase(), n]));
    global.chrome = {
      loadTimes: { loadTimes() { return timing(); } }.loadTimes,
      csi: { csi() { const t = performance.timing; return { onloadT: t.domContentLoadedEventEnd, startE: t.navigationStart, pageT: performance.now(), tran: 15 }; } }.csi,
      app: { isInstalled: false, getDetails() { return null; }, getIsInstalled() { return false; }, installState(f) { f?.('not_installed'); }, runningState() { return 'cannot_run'; }, InstallState: values(['disabled', 'installed', 'not_installed']), RunningState: values(['cannot_run', 'ready_to_run', 'running']) },
    };
  }
  if (global.isSecureContext) {
    offer(Navigator.prototype, ['bluetooth', 'login', 'managed', 'presentation', 'xr'], isNavigator);
    extend(Navigator.prototype, {
      async requestMIDIAccess(options = undefined) { isNavigator(this); return offersPart().requestMIDIAccess(options); },
      async requestMediaKeySystemAccess(keySystem, supportedConfigurations) { isNavigator(this); need(arguments, 2, 'requestMediaKeySystemAccess', 'Navigator'); return keysPart().request(keySystem, supportedConfigurations); },
      async share(data = undefined) { isNavigator(this); return offersPart().share(data); },
      canShare(data = undefined) { isNavigator(this); return offersPart().canShare(data); },
    });
    extend(global, {
      async queryLocalFonts(options = undefined) { windowOnly(this ?? global); return offersPart().queryLocalFonts(options); },
      async getScreenDetails() { windowOnly(this ?? global); return offersPart().getScreenDetails(); },
      fetchLater(input, init = undefined) { windowOnly(this ?? global); need(arguments, 1, 'fetchLater', 'Window'); return wirePart().fetchLater(input, init); },
    });
  }
  lend(Navigator.prototype, ['connection', 'geolocation', 'mediaSession', 'plugins', 'mimeTypes', 'scheduling', 'ink'], isNavigator);
  if (global.isSecureContext) {
    lend(Navigator.prototype, ['wakeLock', 'keyboard', 'virtualKeyboard', 'credentials', 'devicePosture'], isNavigator);
    extend(Navigator.prototype, {
      get clipboard() { isNavigator(this); return CLIPBOARD; },
      async getBattery() { isNavigator(this); return devicePart().getBattery(); },
      async setAppBadge(contents = undefined) { isNavigator(this); if (contents !== undefined && (+contents !== +contents || +contents < 0 || +contents > 9007199254740991 || +contents - +contents !== 0)) throw new TypeError("Failed to execute 'setAppBadge' on 'Navigator': Value is outside the 'unsigned long long' value range."); if (!N.isActive()) throw error('InvalidStateError', 'The document is not fully active.'); },
      async clearAppBadge() { isNavigator(this); if (!N.isActive()) throw error('InvalidStateError', 'The document is not fully active.'); },
      async getInstalledRelatedApps() { isNavigator(this); return []; },
      unregisterProtocolHandler(scheme, url) { isNavigator(this); need(arguments, 2, 'unregisterProtocolHandler', 'Navigator'); },
    });
    N.handlers(global, ['devicemotion', 'deviceorientation', 'deviceorientationabsolute']);
    Object.defineProperty(Navigator.prototype.setAppBadge, 'length', { value: 0, configurable: true });
  } else { delete global.Clipboard; }
  extend(Navigator.prototype, { getGamepads() {
    isNavigator(this);
    if (!N.may('gamepad')) throw error('SecurityError', "Failed to execute 'getGamepads' on 'Navigator': Access to the feature \"gamepad\" is disallowed by permissions policy.");
    return devicePart().getGamepads();
  } });
  register('padsWanted', () => { if (N.allows('gamepad')) devicePart().watchPads(); });
  extend(global, { get speechSynthesis() { windowOnly(this ?? global); return devicePart().speechSynthesis; } });
  register('legacyEvent', (name) => name === 'dragevent' ? new global.DragEvent('') : devicePart().legacyEvent(name));
  replaceable('external', () => devicePart().external);
  fill(global.Document, { get featurePolicy() { return devicePart().policy(this); } });
  fill(cls('HTMLIFrameElement'), { get featurePolicy() { if (!isElementOf(this, 'iframe')) throw new TypeError('Illegal invocation'); return devicePart().policy(this); } });
  fill(cls('HTMLMediaElement'), { get remote() { if (!isMedia(this)) throw new TypeError('Illegal invocation'); return devicePart().remote(this); }, get disableRemotePlayback() { media(this); return this.hasAttribute('disableremoteplayback'); }, set disableRemotePlayback(v) { media(this); this.toggleAttribute('disableremoteplayback', !!v); } });
  if (global.isSecureContext) extend(cls('ServiceWorkerRegistration').prototype, {
    async showNotification(title, options = undefined) { const r = [this.scope, this.active]; need(arguments, 1, 'showNotification', 'ServiceWorkerRegistration'); return notePart().showFor(r[0], `${title}`, options, r[1]); },
    async getNotifications(filter = undefined) { return notePart().listFor(this.scope, filter); },
  });
}
const isElementOf = (e, name) => N.nodeKind(e) === 1 && e.localName === name;
})
