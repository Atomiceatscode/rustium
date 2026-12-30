// ---- workers -------------------------------------------------------------

let workerPort;
{
  /** What a worker reports: why it could not start, or an error in it. */
  const news = (worker) => (failed, message, filename, lineno, colno) => {
    if (failed !== null) {
      N.log('error', `Failed to start a worker: ${failed}.`);
      N.fire(worker, new Event('error', { cancelable: true }));
      return;
    }
    const e = new global.ErrorEvent('error', { message, filename, lineno, colno, cancelable: true, error: null });
    if (N.fire(worker, e)) N.reportAs(message, filename, lineno, colno);
  };
  const options = (name, o) => {
    o ??= {};
    if (name === 'SharedWorker' && typeof o !== 'object' && !callable(o)) o = { name: `${o}` };
    if (typeof o !== 'object' && typeof o !== 'function') throw new TypeError(`Failed to construct '${name}': The provided value is not of type 'WorkerOptions'.`);
    const credentials = o.credentials === undefined ? 'same-origin' : `${o.credentials}`, type = o.type === undefined ? 'classic' : `${o.type}`;
    if (!['omit', 'same-origin', 'include'].includes(credentials)) throw new TypeError(`Failed to construct '${name}': Failed to read the 'credentials' property from 'WorkerOptions': The provided value '${credentials}' is not a valid enum value of type RequestCredentials.`);
    if (!['classic', 'module'].includes(type)) throw new TypeError(`Failed to construct '${name}': Failed to read the 'type' property from 'WorkerOptions': The provided value '${type}' is not a valid enum value of type WorkerType.`);
    return { name: o.name === undefined ? '' : `${o.name}`, module: type === 'module', credentials: type === 'module' ? credentials : 'include' };
  };
  const start = (name, worker, url, o, shared) => {
    const p = N.resolve(usv(url));
    if (!p) throw error('SyntaxError', `Failed to construct '${name}': '${url}' is not a valid URL.`);
    if (p[PROTOCOL] !== 'data:' && p[ORIGIN] !== origin())
      throw error('SecurityError', `Failed to construct '${name}': Script at '${p[HREF]}' cannot be accessed from origin '${origin()}'.`);
    return N.newWorker(p[HREF], o.name, o.module, shared, o.credentials, news(worker));
  };

  class Worker extends EventTarget {
    #id; #port;
    static { workerPort = (w) => w !== null && typeof w === 'object' && #port in w ? w.#port : 0; }
    constructor(url, init = undefined) {
      need(arguments, 1, 'constructor', 'Worker');
      super();
      url = trustedText('TrustedScriptURL', url, 'Worker constructor');
      [this.#id, this.#port] = start('Worker', this, url, options('Worker', init), false);
      mail.set(this.#port, (list) => { if (list) arrived(this, list); else mail.delete(this.#port); });
      N.portOpen(this.#port);
    }
    postMessage(message, o = undefined) {
      need(arguments, 1, 'postMessage', 'Worker');
      const how = "'postMessage' on 'Worker'", t = transfers(o, how);
      N.portPost(this.#port, pack(message, t, how));
    }
    terminate() { mail.delete(this.#port); N.portClose(this.#port); N.stopWorker(this.#id); }
  }
  N.handlers(Worker.prototype, ['message', 'messageerror', 'error']);
  expose('Worker', Worker);

  class SharedWorker extends EventTarget {
    #port;
    constructor(url, init = undefined) {
      need(arguments, 1, 'constructor', 'SharedWorker');
      super();
      url = trustedText('TrustedScriptURL', url, 'SharedWorker constructor');
      const [, port] = start('SharedWorker', this, url, options('SharedWorker', init), true);
      this.#port = new MessagePort(SECRET, port);
    }
    get port() { return this.#port; }
  }
  N.handlers(SharedWorker.prototype, ['error']);
  expose('SharedWorker', SharedWorker);
}

// ---- the inside of a worker ----------------------------------------------

/** What the global object of a worker has besides the language. */
const IN_WORKERS = `AbortController AbortSignal AggregateError Array ArrayBuffer AsyncDisposableStack Atomics BigInt BigInt64Array BigUint64Array Blob Boolean
BackgroundFetchManager BackgroundFetchRecord BackgroundFetchRegistration BroadcastChannel ByteLengthQueuingStrategy CSSKeywordValue CSSMathClamp CSSMathInvert CSSMathMax CSSMathMin CSSMathNegate CSSMathProduct CSSMathSum
CSSMathValue CSSNumericArray CSSNumericValue CSSSkewX CSSSkewY CSSStyleValue CSSUnitValue CSSUnparsedValue Cache CacheStorage CanvasGradient CanvasPattern
CloseEvent CompressionStream CountQueuingStrategy Crypto CryptoKey CustomEvent DOMException DOMMatrix DOMMatrixReadOnly DOMPoint DOMPointReadOnly DOMQuad
DOMRect DOMRectReadOnly DOMStringList DataView Date DecompressionStream DisposableStack Error ErrorEvent EvalError Event EventSource EventTarget File
FileList FileReader FileReaderSync FinalizationRegistry Float16Array Float32Array Float64Array FontFace FontFaceSet FontFaceSetLoadEvent FormData Function Headers IDBCursor
IDBCursorWithValue IDBDatabase IDBFactory IDBIndex IDBKeyRange IDBObjectStore IDBOpenDBRequest IDBRecord IDBRequest IDBTransaction IDBVersionChangeEvent
ImageBitmap ImageBitmapRenderingContext ImageData Infinity Int16Array Int32Array Int8Array Intl Iterator JSON Lock LockManager Map Math MessageChannel
MessageEvent MessagePort NaN NavigatorUAData NetworkInformation Notification Number Object Observable Origin OffscreenCanvas OffscreenCanvasRenderingContext2D
Origin Path2D Performance PerformanceEntry PerformanceMark PerformanceMeasure PerformanceObserver PerformanceObserverEntryList PerformanceResourceTiming
PerformanceServerTiming PermissionStatus Permissions ProgressEvent Promise PromiseRejectionEvent Proxy QuotaExceededError RangeError
ReadableByteStreamController ReadableStream ReadableStreamBYOBReader ReadableStreamBYOBRequest ReadableStreamDefaultController ReadableStreamDefaultReader
ReferenceError Reflect RegExp ReportBody ReportingObserver Request Response Scheduler SecurityPolicyViolationEvent Set StorageManager String Subscriber
SubtleCrypto SuppressedError Symbol SyntaxError TaskController TaskPriorityChangeEvent TaskSignal Temporal TextDecoder TextDecoderStream TextEncoder
TextEncoderStream TextMetrics TransformStream TransformStreamDefaultController TrustedHTML TrustedScript TrustedScriptURL TrustedTypePolicy
TrustedTypePolicyFactory TypeError URIError URL URLPattern URLSearchParams Uint16Array Uint32Array Uint8Array Uint8ClampedArray UserActivation WeakMap
WeakRef WeakSet WebAssembly WebSocket Worker WritableStream WritableStreamDefaultController WritableStreamDefaultWriter XMLHttpRequest
XMLHttpRequestEventTarget XMLHttpRequestUpload console decodeURI decodeURIComponent encodeURI encodeURIComponent escape eval globalThis isFinite isNaN
parseFloat parseInt undefined unescape PressureObserver PressureRecord PushManager PushSubscription PushSubscriptionOptions Serial SerialPort SyncManager USB USBAlternateInterface
USBConfiguration USBConnectionEvent USBDevice USBEndpoint USBInTransferResult USBInterface USBIsochronousInTransferPacket USBIsochronousInTransferResult
USBIsochronousOutTransferPacket USBIsochronousOutTransferResult USBOutTransferResult WebSocketError WebSocketStream AudioData AudioDecoder AudioEncoder EncodedAudioChunk EncodedVideoChunk
GPU GPUAdapter GPUAdapterInfo GPUBindGroup GPUBindGroupLayout GPUBuffer GPUBufferUsage GPUCanvasContext GPUColorWrite GPUCommandBuffer GPUCommandEncoder GPUCompilationInfo
GPUCompilationMessage GPUComputePassEncoder GPUComputePipeline GPUDevice GPUDeviceLostInfo GPUError GPUExternalTexture GPUInternalError GPUMapMode GPUOutOfMemoryError GPUPipelineError
GPUPipelineLayout GPUQuerySet GPUQueue GPURenderBundle GPURenderBundleEncoder GPURenderPassEncoder GPURenderPipeline GPUSampler GPUShaderModule GPUShaderStage GPUSupportedFeatures
GPUSupportedLimits GPUTexture GPUTextureUsage GPUTextureView GPUUncapturedErrorEvent GPUValidationError WGSLLanguageFeatures
RTCDataChannel RTCEncodedAudioFrame RTCEncodedVideoFrame RTCRtpScriptTransformer RTCTransformEvent KeyFrameRequestEvent
WebTransport WebTransportBidirectionalStream WebTransportDatagramDuplexStream WebTransportDatagramsWritable WebTransportError WebTransportReceiveStream WebTransportSendGroup WebTransportSendStream
ImageDecoder ImageTrack ImageTrackList VideoColorSpace VideoDecoder VideoEncoder VideoFrame
CropTarget RestrictionTarget FileSystemDirectoryHandle FileSystemFileHandle FileSystemHandle FileSystemObserver FileSystemSyncAccessHandle FileSystemWritableFileStream HID HIDConnectionEvent
HIDDevice HIDInputReportEvent IdleDetector MediaCapabilities NavigationPreloadManager PeriodicSyncManager ServiceWorkerRegistration StorageBucket StorageBucketManager
WebGL2RenderingContext WebGLActiveInfo WebGLBuffer WebGLContextEvent WebGLFramebuffer WebGLObject WebGLProgram WebGLQuery WebGLRenderbuffer WebGLRenderingContext WebGLSampler WebGLShader
WebGLShaderPrecisionFormat WebGLSync WebGLTexture WebGLTransformFeedback WebGLUniformLocation WebGLVertexArrayObject`.split(/\s+/);

register('workerScope', (which, module, name) => {
  const shared = which === 1, serves = which === 2;
  // Matrices have nothing to do with CSS without a page.
  delete DOMMatrixReadOnly.prototype.toString; delete DOMMatrix.prototype.setMatrixValue;
  class WorkerGlobalScope extends EventTarget { constructor(key = 0) { secret(key); super(); } }
  class DedicatedWorkerGlobalScope extends WorkerGlobalScope {}
  class SharedWorkerGlobalScope extends WorkerGlobalScope {}
  const cls = shared ? SharedWorkerGlobalScope : DedicatedWorkerGlobalScope, className = shared ? 'SharedWorkerGlobalScope' : 'DedicatedWorkerGlobalScope';

  class WorkerLocation { constructor(key = 0) { secret(key); } toString() { return this.href; } }
  ['href', 'origin', 'protocol', null, null, 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach((n, i) => {
    if (n) extend(WorkerLocation.prototype, Object.defineProperty({}, n, { get: { [`get ${n}`]() { if (!(this instanceof WorkerLocation)) throw new TypeError('Illegal invocation'); return pageParts()[i]; } }[`get ${n}`], enumerable: true, configurable: true }));
  });
  const location = new WorkerLocation(SECRET);

  class WorkerNavigator { constructor(key = 0) { secret(key); } }
  for (const n of ['permissions', 'hardwareConcurrency', 'appCodeName', 'appName', 'appVersion', 'platform', 'product', 'userAgent', 'language', 'languages', 'onLine', 'connection', 'deviceMemory', 'userAgentData', 'locks', 'storage', 'storageBuckets', 'mediaCapabilities', 'usb', 'hid', 'serial', 'gpu'])
    if (n in navigator) Object.defineProperty(WorkerNavigator.prototype, n, { get: { [`get ${n}`]() { return navigator[n]; } }[`get ${n}`], enumerable: true, configurable: true });
  const own = new WorkerNavigator(SECRET);

  const scope = WorkerGlobalScope.prototype;
  for (const n of ['origin', 'isSecureContext', 'crossOriginIsolated', 'scheduler', 'performance', 'trustedTypes', 'crypto', 'indexedDB', 'fonts', 'atob', 'btoa', 'clearInterval', 'clearTimeout', 'createImageBitmap', 'fetch', 'queueMicrotask', 'reportError', 'setInterval', 'setTimeout', 'structuredClone', 'caches']) {
    const d = Object.getOwnPropertyDescriptor(global, n);
    if (d) Object.defineProperty(scope, n, { ...d, configurable: true });
  }
  extend(scope, { get fonts() { return pageFonts; } });
  const frames = {};
  for (const n of ['requestAnimationFrame', 'cancelAnimationFrame']) frames[n] = global[n];
  extend(scope, {
    get self() { return global; }, get location() { return location; }, get navigator() { return own; },
    importScripts(...urls) {
      if (module) throw new TypeError("Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts().");
      const list = urls.map((u) => {
        u = trustedText('TrustedScriptURL', u, 'WorkerGlobalScope importScripts');
        const p = N.url(usv(u), N.baseUrl());
        if (!p) throw error('SyntaxError', `Failed to execute 'importScripts' on 'WorkerGlobalScope': The URL '${u}' is invalid.`);
        return p;
      });
      for (const p of list) {
        const fail = () => { throw error('NetworkError', `Failed to execute 'importScripts' on 'WorkerGlobalScope': The script at '${p[HREF]}' failed to load.`); };
        const [err, status, url, headers, body] = N.fetchNow(p[HREF], 'GET', ['accept', '*/*', 'sec-fetch-dest', 'script', 'sec-fetch-mode', 'no-cors'], null, 1024);
        if (err || status < 200 || status > 299) fail();
        let type = '';
        for (let i = 0; i < headers.length; i += 2) if (headers[i].toLowerCase() === 'content-type') type = headers[i + 1];
        if (/^https?:/.test(url) && !N.isJavaScript(type)) fail();
        const muted = !/^(blob|data):/.test(url) && N.url(url)[ORIGIN] !== origin();
        try { N.runScript(decodeUtf8(new Uint8Array(body)), url); } catch (e) { if (muted) throw error('NetworkError', 'Script error.'); throw e; }
      }
    },
  });
  N.handlers(scope, ['error', 'languagechange', 'offline', 'online', 'rejectionhandled', 'unhandledrejection']);
  constants(cls, { TEMPORARY: 0, PERSISTENT: 1 });

  delete XMLHttpRequest.prototype.responseXML;
  delete Performance.prototype.timing; delete Performance.prototype.navigation; delete Performance.prototype.eventCounts;
  entries.navigation = [];
  const dedicated = shared || serves ? [] : ['MediaSource', 'MediaSourceHandle', 'SourceBuffer', 'SourceBufferList', 'TimeRanges'];
  if (dedicated.length) extend(MediaSource.prototype, { get handle() { return handleFor(this); } });
  if (!serves) N.reduce([...IN_WORKERS, ...dedicated], cls.prototype);
  if (!serves) Object.defineProperty(global, 'name', {
    get: { name() { return name; } }.name, enumerable: true, configurable: true,
    set: { name(v) { Object.defineProperty(global, 'name', { value: v, writable: true, enumerable: true, configurable: true }); } }.name,
  });
  if (serves) serviceScope(WorkerGlobalScope, scope);
  else if (shared) {
    N.handlers(global, ['connect']);
    register('connect', (id) => { N.portTake(id); const p = new MessagePort(SECRET, id); N.fire(global, N.message('connect', '', '', p, [p])); });
  } else {
    let port = 0;
    N.handlers(global, ['message', 'messageerror', 'rtctransform']);
    extend(global, frames);
    extend(global, {
      postMessage(message, options = undefined) {
        need(arguments, 1, 'postMessage', 'DedicatedWorkerGlobalScope');
        const how = "'postMessage' on 'DedicatedWorkerGlobalScope'";
        N.portPost(port, pack(message, transfers(options, how), how));
      },
    });
    register('workerPort', (id) => {
      port = id;
      N.portTake(id);
      mail.set(id, (list) => { if (list?.[0] === 'transform') throughPart().begin(list[1], list.slice(2)); else if (list) arrived(global, list); });
    });
    register('connect', () => N.portOpen(port));
  }
  if (!serves) extend(global, { close() { N.closeWorker(); } });
  expose('WorkerGlobalScope', WorkerGlobalScope);
  if (!serves) expose(className, cls);
  expose('WorkerLocation', WorkerLocation);
  expose('WorkerNavigator', WorkerNavigator);
  if (!serves) expose('FileReaderSync', class FileReaderSync {
    #b(blob) { if (!(blob instanceof Blob)) throw new TypeError("Failed to read: parameter 1 is not of type 'Blob'."); return blobBytes(blob); }
    readAsText(blob, encoding = 'utf-8') { const b = this.#b(blob); return N.decode(N.newDecoder(encoding, false), b, false, true); }
    readAsArrayBuffer(blob) { return this.#b(blob).slice().buffer; }
    readAsDataURL(blob) { const b = this.#b(blob); return `data:${blob.type || 'application/octet-stream'};base64,${N.base64(b)}`; }
    readAsBinaryString(blob) { return N.latin1(this.#b(blob)); }
  });
});
