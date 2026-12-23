// ---- fetching ------------------------------------------------------------

const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const FORBIDDEN = new Set(['accept-charset', 'accept-encoding', 'access-control-request-headers', 'access-control-request-method', 'connection', 'content-length', 'cookie', 'cookie2', 'date', 'dnt', 'expect', 'host', 'keep-alive', 'origin', 'referer', 'set-cookie', 'te', 'trailer', 'transfer-encoding', 'upgrade', 'via']);
const isForbidden = (n) => FORBIDDEN.has(n) || n.startsWith('sec-') || n.startsWith('proxy-');
/** Headers that would let a page use a method that it must not. */
const isOverride = (n, v) => /^x-(http-method|http-method-override|method-override)$/.test(n) && v.split(',').some((m) => /^(connect|trace|track)$/i.test(m.trim()));
let headerList, newHeaders;
class Headers {
  #list = []; #guard = 'none';
  static {
    headerList = (h) => h.#list;
    newHeaders = (list, guard) => { const h = new Headers(); h.#list = list; h.#guard = guard; return h; };
  }
  constructor(init = undefined) { if (init !== undefined) this.#fill(init); }
  #fill(init) {
    if (init === null || typeof init !== 'object') throw new TypeError("Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.");
    if (init[Symbol.iterator]) for (const p of init) {
      const l = sequence(p);
      if (l.length !== 2) throw new TypeError("Failed to construct 'Headers': Invalid value");
      this.append(l[0], l[1]);
    } else for (const k of Reflect.ownKeys(init)) if (Object.getOwnPropertyDescriptor(init, k)?.enumerable) this.append(k, init[k]);
  }
  #name(n) {
    n = `${n}`;
    if (!TOKEN.test(n)) throw new TypeError(`Failed to execute on 'Headers': Invalid name`);
    if (this.#guard === 'immutable') throw new TypeError('Headers are immutable');
    return n.toLowerCase();
  }
  #value(v) {
    v = `${v}`.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (/[\0\r\n]|[^\0-\xff]/.test(v)) throw new TypeError(`Failed to execute on 'Headers': Invalid value`);
    return v;
  }
  append(name, value) { need(arguments, 2, 'append', 'Headers'); const n = this.#name(name), v = this.#value(value); if (this.#guard === 'request' && (isForbidden(n) || isOverride(n, v))) return; this.#list.push([n, v]); }
  delete(name) { const n = this.#name(name); this.#list = this.#list.filter((h) => h[0] !== n); }
  get(name) {
    if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'get' on 'Headers': Invalid name");
    const n = `${name}`.toLowerCase(), l = this.#list.filter((h) => h[0] === n);
    return l.length ? l.map((h) => h[1]).join(', ') : null;
  }
  getSetCookie() { return this.#list.filter((h) => h[0] === 'set-cookie').map((h) => h[1]); }
  has(name) { if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'has' on 'Headers': Invalid name"); const n = `${name}`.toLowerCase(); return this.#list.some((h) => h[0] === n); }
  set(name, value) {
    need(arguments, 2, 'set', 'Headers');
    const n = this.#name(name), v = this.#value(value);
    if (this.#guard === 'request' && (isForbidden(n) || isOverride(n, v))) return;
    const i = this.#list.findIndex((h) => h[0] === n);
    if (i < 0) this.#list.push([n, v]);
    else { this.#list[i] = [n, v]; this.#list = this.#list.filter((h, k) => k <= i || h[0] !== n); }
  }
}
pairs(Headers, 'Headers', (h) => {
  const names = [...new Set(headerList(h).map((x) => x[0]))].sort();
  return names.flatMap((n) => n === 'set-cookie' ? h.getSetCookie().map((v) => [n, v]) : [[n, h.get(n)]]);
});
expose('Headers', Headers);

let formData;
class FormData {
  #list = [];
  static { formData = (f) => f.#list; }
  constructor(form = undefined, submitter = null) {
    if (form === undefined) return;
    if (!(form instanceof global.HTMLFormElement)) throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
    if (submitter !== null && submitter !== undefined) {
      if (!(submitter instanceof global.HTMLElement)) throw new TypeError("Failed to construct 'FormData': parameter 2 is not of type 'HTMLElement'.");
      if (!(submitter.localName === 'button' && submitter.type === 'submit' || submitter.localName === 'input' && /^(submit|image)$/.test(submitter.type))) throw new TypeError("Failed to construct 'FormData': The specified element is not a submit button.");
      if (N.formOwner(submitter) !== form) throw error('NotFoundError', "Failed to construct 'FormData': The specified element is not owned by this form element.");
    }
    if (!makeEntries(form, submitter ?? null, 'UTF-8', this)) throw error('InvalidStateError', "Failed to construct 'FormData': The form is constructing entry list.");
  }
  #entry(name, value, filename) {
    if (value instanceof Blob) {
      if (!(value instanceof File) || filename !== undefined) value = new File([value], filename ?? value.name ?? 'blob', { type: value.type });
    } else value = usv(value);
    return [usv(name), value];
  }
  append(name, value, filename = undefined) { need(arguments, 2, 'append', 'FormData'); this.#list.push(this.#entry(name, value, filename)); }
  delete(name) { name = usv(name); this.#list = this.#list.filter((e) => e[0] !== name); }
  get(name) { name = usv(name); return this.#list.find((e) => e[0] === name)?.[1] ?? null; }
  getAll(name) { name = usv(name); return this.#list.filter((e) => e[0] === name).map((e) => e[1]); }
  has(name) { name = usv(name); return this.#list.some((e) => e[0] === name); }
  set(name, value, filename = undefined) {
    need(arguments, 2, 'set', 'FormData');
    const e = this.#entry(name, value, filename), i = this.#list.findIndex((x) => x[0] === e[0]);
    if (i < 0) this.#list.push(e);
    else { this.#list[i] = e; this.#list = this.#list.filter((x, k) => k <= i || x[0] !== e[0]); }
  }
}
pairs(FormData, 'FormData', (f) => formData(f));
expose('FormData', FormData);
/** Forms whose list is being made: that cannot start again meanwhile. */
const listing = new WeakSet();
const pressedAt = new WeakMap();
global.addEventListener?.('click', (e) => {
  const t = e.composedPath()[0];
  if (t?.localName !== 'input' || t.type !== 'image') return;
  const r = e.isTrusted && (e.clientX || e.clientY) ? t.getBoundingClientRect() : null;
  pressedAt.set(t, r ? [Math.max(0, Math.trunc(e.clientX - r.x)), Math.max(0, Math.trunc(e.clientY - r.y))] : [0, 0]);
}, true);
/** The text of a `<textarea wrap=hard>`: no line is longer than its columns. */
function wrapped(e) {
  const v = e.value;
  if (e.getAttribute('wrap')?.toLowerCase() !== 'hard') return v;
  const n = e.cols, out = [];
  for (let line of v.split('\n')) {
    while (line.length > n) {
      const at = line.lastIndexOf(' ', n - 1), cut = at > 0 ? at + 1 : n;
      out.push(line.slice(0, cut)); line = line.slice(cut);
    }
    out.push(line);
  }
  return out.join('\n');
}
const DIRNAME = /^(hidden|text|search|tel|url|email|password|submit|reset|button)$/;
/** The names and values of the controls of a form (HTML Standard §4.10.22.4). */
function formEntries(form, submitter, charset) {
  const out = [], put = (k, v) => out.push([usv(k), typeof v === 'string' ? usv(v) : v]);
  const list = [...form.getRootNode().querySelectorAll('*')].filter((e) => (/^(button|input|select|textarea)$/.test(e.localName) || e.localName.includes('-') && isAssociated(e)) && N.formOwner(e) === form);
  for (const e of list) {
    if (N.isDisabled(e) || e.closest('datalist')) continue;
    const kind = e.localName, type = e.type, name = e.getAttribute('name') ?? '';
    if (kind.includes('-')) {
      const v = formValueOf(e);
      if (v instanceof FormData) for (const [k, x] of formData(v)) out.push([k, x]);
      else if (v !== null && v !== undefined && name) put(name, v);
      continue;
    }
    if (kind === 'input' && type === 'image') {
      if (e !== submitter) continue;
      const [x, y] = pressedAt.get(e) ?? [0, 0], p = name ? `${name}.` : '';
      put(`${p}x`, `${x}`); put(`${p}y`, `${y}`);
      continue;
    }
    if ((kind === 'button' || kind === 'input' && /^(submit|reset|button)$/.test(type)) && e !== submitter) continue;
    if (!name) continue;
    if (kind === 'select') { for (const o of e.selectedOptions) if (!o.matches(':disabled')) put(name, o.value); continue; }
    if (kind === 'input' && (type === 'checkbox' || type === 'radio')) { if (e.checked) put(name, e.value); continue; }
    if (kind === 'input' && type === 'file') {
      if (e.files.length) for (const f of e.files) put(name, f);
      else put(name, new File([], '', { type: 'application/octet-stream' }));
      continue;
    }
    if (kind === 'input' && type === 'hidden' && name.toLowerCase() === '_charset_') put(name, charset ?? 'UTF-8');
    else if (kind === 'textarea') put(name, wrapped(e));
    else put(name, kind === 'input' && type === 'submit' && !e.hasAttribute('value') ? 'Submit' : e.value);
    const dir = e.getAttribute('dirname');
    if (dir && (kind === 'textarea' || kind === 'input' && DIRNAME.test(type))) put(dir, e.matches(':dir(rtl)') ? 'rtl' : 'ltr');
  }
  return out;
}
/** Makes the list for a form and lets the page change it, or gives null. */
function makeEntries(form, submitter, charset, data = new FormData()) {
  if (listing.has(form)) return null;
  listing.add(form);
  try {
    formData(data).push(...formEntries(form, submitter, charset));
    N.fire(form, new global.FormDataEvent('formdata', { bubbles: true, formData: data }));
  } finally { listing.delete(form); }
  return data;
}
/** What was last sent, for `navigate` events. */
let lastMade = null;
register('lastEntries', () => { const d = lastMade; lastMade = null; return d; });
register('formEntries', (form, submitter, charset) => {
  const d = lastMade = makeEntries(form, submitter, charset);
  return d && formData(d).map(([k, v]) => typeof v === 'string' ? [k, v] : [k, v.name, v.type || 'application/octet-stream', blobBytes(v)]);
});

/** Bytes, type and source of a request or response body. */
function toBody(v) {
  if (v === null || v === undefined) return { bytes: null, type: null };
  if (streams.isReadable(v)) {
    const s = streams.readableOf(v);
    if (s.disturbed || streams.isLocked(s)) throw new TypeError('Response body object should not be disturbed or locked');
    return { bytes: null, stream: s, type: null };
  }
  if (v instanceof Blob) return { bytes: blobBytes(v), type: v.type || null };
  if (v instanceof ArrayBuffer || ArrayBuffer.isView(v)) return { bytes: viewBytes(v).slice(), type: null };
  if (v instanceof URLSearchParams) return { bytes: encodeText(v), type: 'application/x-www-form-urlencoded;charset=UTF-8' };
  if (v instanceof FormData) {
    const boundary = `----RustiumFormBoundary${uuid().replaceAll('-', '').slice(0, 16)}`;
    const esc = (s) => s.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
    const parts = [];
    for (const [k, x] of formData(v)) {
      let head = `--${boundary}\r\nContent-Disposition: form-data; name="${esc(k.replace(/\r?\n|\r/g, '\r\n'))}"`;
      if (x instanceof Blob) parts.push(encodeText(`${head}; filename="${esc(x.name)}"\r\nContent-Type: ${x.type || 'application/octet-stream'}\r\n\r\n`), blobBytes(x), encodeText('\r\n'));
      else parts.push(encodeText(`${head}\r\n\r\n${x.replace(/\r?\n|\r/g, '\r\n')}\r\n`));
    }
    parts.push(encodeText(`--${boundary}--\r\n`));
    return { bytes: join(parts), type: `multipart/form-data; boundary=${boundary}` };
  }
  return { bytes: encodeText(`${v}`), type: 'text/plain;charset=UTF-8' };
}
function parseMultipart(bytes, boundary) {
  const text = N.latin1(bytes), out = new FormData();
  for (const part of text.split(`--${boundary}`).slice(1, -1)) {
    const i = part.indexOf('\r\n\r\n');
    const head = part.slice(0, i), body = part.slice(i + 4, -2);
    const get = (k) => { const m = new RegExp(`; ${k}="([^"]*)"`).exec(head); return m ? decodeUtf8(raw(m[1])) : undefined; };
    const name = get('name'), filename = get('filename');
    if (name === undefined) throw new TypeError('Failed to fetch');
    if (filename === undefined) out.append(name, decodeUtf8(raw(body)));
    else out.append(name, new File([raw(body)], filename, { type: /content-type: *(.*)/i.exec(head)?.[1] ?? 'text/plain' }));
  }
  return out;
}
const raw = (s) => Uint8Array.from(s, (c) => c.charCodeAt(0));

/** Members of Request and Response that read the body. A body has bytes, or a
 * stream with the state of a readable stream, or neither. The stream of known
 * bytes is only made when someone asks for it. */
const bodies = new WeakMap();
const bodyStream = (b) => {
  if (b.stream || b.bytes === null) return b.stream ?? null;
  const s = b.stream = streams.bytesStream(b.used ? new Uint8Array(0) : b.bytes);
  if (b.used) { s.disturbed = true; streams.newReader(s, false); }
  return s;
};
const isUsed = (b) => !!b.used || !!b.stream?.disturbed;
/** A disturbed or locked body can no longer be read. */
const isTaken = (b) => isUsed(b) || !!b.stream && streams.isLocked(b.stream);
async function consume(o, name) {
  const b = bodies.get(o);
  if (!b) throw new TypeError('Illegal invocation');
  if (isTaken(b)) throw new TypeError(`Failed to execute '${name}' on '${o[Symbol.toStringTag]}': body stream ${isUsed(b) ? 'already read' : 'is locked'}`);
  // In a box, so that nobody takes the bytes for a promise.
  const box = { __proto__: null, bytes: b.bytes ?? new Uint8Array(0) };
  if (b.stream) await new Promise((yes, no) => streams.readAll(b.stream, (v) => { box.bytes = v; yes(); }, no));
  else if (b.bytes !== null) b.used = true;
  return box;
}
/** Makes two bodies of one. */
function splitBody(o) {
  const b = bodies.get(o);
  if (!b.stream) return { ...b };
  const [x, y] = streams.tee(b.stream, true);
  b.stream = x; b.bytes = null;
  return { ...b, stream: y };
}
const bodyMembers = {
  get body() { const s = bodyStream(bodies.get(this)); return s && streams.wrapReadable(s); },
  get bodyUsed() { return isUsed(bodies.get(this)); },
  async arrayBuffer() { const { bytes } = await consume(this, 'arrayBuffer'); return bytes.slice().buffer; },
  async bytes() { return (await consume(this, 'bytes')).bytes.slice(); },
  async blob() { return new Blob(SECRET, { bytes: (await consume(this, 'blob')).bytes, type: (this.headers.get('content-type') ?? '').toLowerCase() }); },
  async text() { return decodeUtf8((await consume(this, 'text')).bytes); },
  async json() { return JSON.parse(decodeUtf8((await consume(this, 'json')).bytes)); },
  textStream() {
    const b = bodies.get(this);
    if (isTaken(b)) throw new TypeError(`Failed to execute 'textStream' on '${this[Symbol.toStringTag]}': body stream is locked or already read`);
    const s = bodyStream(b) ?? streams.bytesStream(new Uint8Array(0)), d = new TextDecoder();
    const t = streams.simple((v) => { const x = d.decode(v, { stream: true }); if (x) t.enqueue(x); }, () => { const x = d.decode(); if (x) t.enqueue(x); });
    streams.handled(streams.pipe(s, t.writable));
    return streams.wrapReadable(t.readable);
  },
  async formData() {
    const type = this.headers.get('content-type') ?? '', { bytes: b } = await consume(this, 'formData');
    const m = /^multipart\/form-data;.*boundary="?([^";]+)/i.exec(type);
    if (m) return parseMultipart(b, m[1]);
    if (/^application\/x-www-form-urlencoded/i.test(type)) { const f = new FormData(); for (const [k, v] of parseForm(decodeUtf8(b))) f.append(k, v); return f; }
    throw new TypeError("Failed to execute 'formData': Failed to fetch");
  },
};

let requestState;
class Request {
  #r;
  static { requestState = (r) => r.#r; }
  constructor(input, init = {}) {
    need(arguments, 1, 'constructor', 'Request');
    init ??= {};
    const from = input instanceof Request ? input.#r : null;
    const parts = from ? from.parts : resolve(usv(input));
    if (!from && (parts[USERNAME] || parts[PASSWORD])) throw new TypeError(`Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: ${input}`);
    let method = init.method !== undefined ? `${init.method}` : from?.method ?? 'GET';
    if (!TOKEN.test(method)) throw new TypeError(`Failed to construct 'Request': '${method}' is not a valid HTTP method.`);
    const upper = method.toUpperCase();
    if (/^(CONNECT|TRACE|TRACK)$/.test(upper)) throw new TypeError(`Failed to construct 'Request': '${method}' HTTP method is unsupported.`);
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/.test(upper)) method = upper;
    const pick = (k, d) => init[k] !== undefined ? `${init[k]}` : from?.[k] ?? d;
    const headers = newHeaders([], 'request');
    for (const [k, v] of init.headers !== undefined ? new Headers(init.headers) : from ? headerList(from.headers) : []) headers.append(k, v);
    const signal = init.signal !== undefined ? init.signal : from?.signal;
    const follow = new AbortSignal(SECRET);
    if (signal) { if (signal.aborted) abortSignal(follow, signal.reason); else signalState(signal).steps.push(() => abortSignal(follow, signal.reason)); }
    this.#r = {
      parts, method, headers, signal: follow,
      mode: pick('mode', 'cors'), credentials: pick('credentials', 'same-origin'), cache: pick('cache', 'default'),
      redirect: pick('redirect', 'follow'), referrer: pick('referrer', 'about:client'), referrerPolicy: pick('referrerPolicy', ''),
      integrity: pick('integrity', ''), keepalive: !!(init.keepalive ?? from?.keepalive), destination: '',
    };
    if (!POLICIES.has(this.#r.referrerPolicy)) throw new TypeError(`Failed to construct 'Request': The provided value '${this.#r.referrerPolicy}' is not a valid enum value of type ReferrerPolicy.`);
    if (init.referrer !== undefined) {
      const text = usv(init.referrer), p = text && N.resolve(text);
      if (text && !p) throw new TypeError(`Failed to construct 'Request': Referrer '${text}' is not a valid URL.`);
      this.#r.referrer = !text ? '' : p[HREF] === 'about:client' || p[ORIGIN] !== origin() ? 'about:client' : p[HREF];
    }
    let body = null;
    if (init.body !== undefined && init.body !== null) {
      if (method === 'GET' || method === 'HEAD') throw new TypeError("Failed to construct 'Request': Request with GET/HEAD method cannot have body.");
      body = toBody(init.body);
      if (body.stream && init.duplex === undefined) throw new TypeError("Failed to construct 'Request': The `duplex` member must be specified for a request with a streaming body");
      if (body.stream && init.keepalive) throw new TypeError("Failed to construct 'Request': A request with a streaming body cannot be kept alive.");
      if (body.type && !headers.has('content-type')) headers.append('Content-Type', body.type);
    } else if (from) {
      const b = bodies.get(input);
      if (isTaken(b)) throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used.");
      body = { ...b };
      if (b.stream) {
        const t = new streams.Transform({});
        streams.handled(streams.pipe(b.stream, t.writable));
        body = { bytes: null, stream: t.readable };
      } else if (b.bytes !== null) b.used = true;
    }
    bodies.set(this, { bytes: null, ...body });
  }
  get method() { return this.#r.method; }
  get url() { return this.#r.parts[HREF]; }
  get headers() { return this.#r.headers; }
  get destination() { return this.#r.destination; }
  get referrer() { return this.#r.referrer; }
  get referrerPolicy() { return this.#r.referrerPolicy; }
  get mode() { return this.#r.mode; }
  get credentials() { return this.#r.credentials; }
  get cache() { return this.#r.cache; }
  get redirect() { return this.#r.redirect; }
  get integrity() { return this.#r.integrity; }
  get keepalive() { return this.#r.keepalive; }
  get signal() { return this.#r.signal; }
  get duplex() { return 'half'; }
  get isHistoryNavigation() { return false; }
  clone() {
    const b = bodies.get(this);
    if (isTaken(b)) throw new TypeError("Failed to execute 'clone' on 'Request': Request body is already used");
    // The body does not move to the new one here.
    bodies.set(this, { bytes: null });
    let r;
    try { r = new Request(this); } finally { bodies.set(this, b); }
    bodies.set(r, splitBody(this));
    return r;
  }
}
extend(Request.prototype, bodyMembers);
expose('Request', Request);

const STATUS = { 200: 'OK', 201: 'Created', 202: 'Accepted', 204: 'No Content', 206: 'Partial Content', 301: 'Moved Permanently', 302: 'Found', 303: 'See Other', 304: 'Not Modified', 307: 'Temporary Redirect', 308: 'Permanent Redirect', 400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 408: 'Request Timeout', 409: 'Conflict', 410: 'Gone', 413: 'Payload Too Large', 415: 'Unsupported Media Type', 422: 'Unprocessable Entity', 429: 'Too Many Requests', 500: 'Internal Server Error', 501: 'Not Implemented', 502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout' };
let newResponse;
class Response {
  #r = { type: 'default', url: '', status: 200, statusText: '', redirected: false };
  #headers = new Headers();
  static {
    newResponse = (r, headers, bytes, stream = null) => { const x = new Response(); x.#r = r; x.#headers = newHeaders(headers, 'immutable'); bodies.set(x, { bytes, stream }); return x; };
  }
  constructor(body = null, init = {}) {
    init ??= {};
    const status = init.status === undefined ? 200 : init.status & 65535;
    if (status < 200 || status > 599) throw new RangeError(`Failed to construct 'Response': The status provided (${init.status}) is outside the range [200, 599].`);
    this.#r.status = status; this.#r.statusText = `${init.statusText ?? ''}`;
    if (init.headers !== undefined) this.#headers = new Headers(init.headers);
    const b = toBody(body);
    if (body != null) {
      if ([204, 205, 304].includes(status)) throw new TypeError("Failed to construct 'Response': Response with null body status cannot have body");
      if (b.type && !this.#headers.has('content-type')) this.#headers.append('Content-Type', b.type);
    }
    bodies.set(this, b);
  }
  static error() { return newResponse({ type: 'error', url: '', status: 0, statusText: '', redirected: false }, [], null); }
  static redirect(url, status = 302) {
    if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError("Failed to execute 'redirect' on 'Response': Invalid status code");
    return newResponse({ type: 'default', url: '', status, statusText: '', redirected: false }, [['location', resolve(url)[HREF]]], null);
  }
  static json(data, init = {}) {
    const s = JSON.stringify(data);
    if (s === undefined) throw new TypeError("Failed to execute 'json' on 'Response': The data is not JSON serializable");
    const h = new Headers(init?.headers);
    if (!h.has('content-type')) h.append('content-type', 'application/json');
    return new Response(s, { ...init, headers: h });
  }
  get type() { return this.#r.type; }
  get url() { return this.#r.url; }
  get redirected() { return this.#r.redirected; }
  get status() { return this.#r.status; }
  get ok() { return this.#r.status >= 200 && this.#r.status < 300; }
  get statusText() { return this.#r.statusText; }
  get headers() { return this.#headers; }
  clone() {
    if (isTaken(bodies.get(this))) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
    const list = () => headerList(this.#headers).map((h) => [...h]), r = newResponse(this.#r, list(), null);
    r.#headers = newHeaders(list(), 'none');
    bodies.set(r, splitBody(this));
    return r;
  }
}
extend(Response.prototype, bodyMembers);
expose('Response', Response);

const SAFE = new Set(['accept', 'accept-language', 'content-language', 'content-type', 'range']);
const EXPOSED = new Set(['cache-control', 'content-language', 'content-length', 'content-type', 'expires', 'last-modified', 'pragma']);
const isSafe = ([n, v]) => SAFE.has(n) && v.length <= 128 && (n !== 'content-type' || /^\s*(application\/x-www-form-urlencoded|multipart\/form-data|text\/plain)\s*(;|$)/i.test(v));

const POLICIES = new Set(['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url']);
const CACHE_MODES = ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'];

/** One request with the rules that keep the data of other sites private.
 * Calls back with an error, or type, status, url, headers, and bytes. With
 * `live` there can be a stream in place of the bytes. */
function load({ sync = false, parts, method, headers, body, mode = 'cors', credentials = 'same-origin', redirect = 'follow', cache = 'default', background = true, live = false, media = false, quiet = false, referrer, policy }, done) {
  const first = parts[HREF];
  let id = 0, stopped = false, feed = null;
  const fail = (why) => { if (!stopped) done(why ?? 'Failed to fetch'); };
  const self = origin(), later = sync ? (f) => f() : queueMicrotask;
  const step = (parts, method, body, hops, tainted) => {
    const request = (...a) => {
      const f = a.pop(), rest = [referrer, policy, hops ? first : undefined];
      if (!sync) return N.fetch(...a, f, ...rest);
      f(...N.fetchNow(...a, null, ...rest));
      return 0;
    };
    const scheme = parts[PROTOCOL];
    const local = scheme === 'data:' || scheme === 'blob:' && parts[ORIGIN] === self;
    if (scheme === 'blob:' && !local || scheme === 'about:') return later(() => fail());
    const cross = !local && (tainted || parts[ORIGIN] !== self || self === 'null');
    if (cross && mode === 'same-origin') return later(() => fail());
    const cookies = credentials === 'include' || credentials === 'same-origin' && !cross;
    const checked = cross && mode === 'cors';
    const list = headers.slice();
    if (!list.some((h) => h[0] === 'accept')) list.push(['accept', '*/*']);
    const extra = [];
    if (cross && mode === 'cors' || method !== 'GET' && method !== 'HEAD' && !local) extra.push(['origin', self]);
    extra.push(['sec-fetch-dest', 'empty'], ['sec-fetch-mode', mode], ['sec-fetch-site', cross ? 'cross-site' : 'same-origin']);
    const allowed = (h) => { const o = h.get('access-control-allow-origin'); return o === self || o === '*' && !cookies ? !cookies || h.get('access-control-allow-credentials') === 'true' : false; };
    const go = () => {
      id = request(parts[HREF], method, [...list, ...extra].flat(), body, (cookies ? 0 : 1) | 2 | (live && (media || mode !== 'no-cors') ? 8 : 0) | CACHE_MODES.indexOf(cache) << 4 | (quiet ? 256 : 0) | (media ? 512 : 0), (err, status, url, pairs, buffer, more) => {
        if (stopped) return;
        if (feed) return feed(err, status);
        if (err) return fail(err);
        const h = [];
        for (let i = 0; i < pairs.length; i += 2) h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
        const all = newHeaders(h, 'none');
        const location = all.get('location');
        if (checked && !allowed(all)) {
          N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy.`);
          return fail();
        }
        if ([301, 302, 303, 307, 308].includes(status) && location !== null) {
          if (redirect === 'error') return fail();
          if (redirect === 'manual') return done(null, { type: 'opaqueredirect', status: 0, url: parts[HREF], headers: [], bytes: null, redirected: false });
          const next = N.url(location, parts[HREF]);
          if (mode === 'cors' && next && next[ORIGIN] !== parts[ORIGIN] && (next[USERNAME] || next[PASSWORD])) return fail();
          if (!next || hops >= 20 || !/^https?:$/.test(next[PROTOCOL])) return fail();
          if (!next[HASH] && parts[HASH]) { const n = N.setUrlPart(next[HREF], 'hash', parts[HASH]); if (n) next.splice(0, next.length, ...n); }
          const told = (all.get('referrer-policy') ?? '').split(',').map((x) => x.trim().toLowerCase()).filter((x) => x && POLICIES.has(x)).pop();
          if (told) policy = told;
          const get = status === 303 && method !== 'HEAD' || (status === 301 || status === 302) && method === 'POST';
          return step(next, get ? 'GET' : method, get ? null : body, hops + 1, cross && next[ORIGIN] !== parts[ORIGIN]);
        }
        const bytes = more ? null : new Uint8Array(buffer);
        // Pages do not get to see this, whatever site it is from.
        if (media) return done(null, { status, bytes, feed: more ? (f) => { feed = f; } : null });
        const stream = more ? streams.createBytes({ cancel() { stopped = true; N.abort(id); return streams.nothing(); } }) : null;
        if (stream) feed = (err, buffer) => {
          const c = stream.controller;
          if (stream.state !== 'readable') return;
          if (err) c.fail(new TypeError('network error'));
          else if (buffer) c.enqueue(new Uint8Array(buffer));
          else { c.close(); if (c.pulls.length) c.respond(0); }
        };
        if (cross && mode === 'no-cors') return done(null, { type: 'opaque', status: 0, url: '', headers: [], bytes: null, redirected: false, bytesFor: bytes });
        let seen = h.filter((x) => x[0] !== 'set-cookie' && x[0] !== 'set-cookie2');
        if (cross) {
          const more = (all.get('access-control-expose-headers') ?? '').toLowerCase().split(',').map((x) => x.trim());
          seen = seen.filter((x) => EXPOSED.has(x[0]) || more.includes(x[0]) || more.includes('*') && !cookies);
        }
        const empty = method === 'HEAD' || [101, 204, 205, 304].includes(status);
        done(null, { type: cross ? 'cors' : 'basic', status, url: parts[HREF].split('#')[0], headers: seen, bytes: empty ? null : bytes, stream: empty ? null : stream, redirected: hops > 0 });
      });
    };
    const unsafe = headers.filter((h) => !isSafe(h)).map((h) => h[0]).sort();
    if (!checked || /^(GET|HEAD|POST)$/.test(method) && !unsafe.length) return go();
    // Ask the other site first.
    const ask = ['accept', '*/*', 'origin', self, 'access-control-request-method', method];
    if (unsafe.length) ask.push('access-control-request-headers', [...new Set(unsafe)].join(','));
    id = request(parts[HREF], 'OPTIONS', ask, null, 3, (err, status, url, pairs) => {
      if (stopped) return;
      const h = [];
      if (!err) for (let i = 0; i < pairs.length; i += 2) h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
      const all = newHeaders(h, 'none');
      const list = (n) => (all.get(n) ?? '').toLowerCase().split(',').map((x) => x.trim());
      const methods = list('access-control-allow-methods'), names = list('access-control-allow-headers');
      const any = (l) => l.includes('*') && !cookies;
      const ok = !err && status >= 200 && status < 300 && allowed(all)
        && (/^(GET|HEAD|POST)$/.test(method) || methods.includes(method.toLowerCase()) || any(methods))
        && unsafe.every((n) => names.includes(n) || any(names) && n !== 'authorization');
      if (ok) return go();
      N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy: the preflight request was refused.`);
      fail();
    });
  };
  step(parts, method, body, 0, false);
  return () => { stopped = true; N.abort(id); };
}

extend(global, {
  fetch(input, init = undefined) {
    return new Promise((yes, no) => {
      need(arguments, 1, 'fetch', 'Window');
      const r = new Request(input, init), s = requestState(r);
      if (s.signal.aborted) return no(s.signal.reason);
      let stop = null;
      const fail = () => no(new TypeError('Failed to fetch'));
      let got = null;
      const send = (bytes) => {
        if (s.signal.aborted) return;
        stop = load({ ...s, referrer: s.referrer === 'about:client' ? undefined : s.referrer, policy: s.referrerPolicy || undefined, headers: headerList(s.headers), body: bytes, live: true }, (err, x) => {
          if (err) return fail();
          const r = newResponse({ type: x.type, url: x.url, status: x.status, statusText: x.type === 'opaque' ? '' : x.reason ?? STATUS[x.status] ?? '', redirected: x.redirected }, x.headers, x.bytes, x.stream);
          got = bodies.get(r);
          yes(r);
        });
      };
      const b = bodies.get(r);
      signalState(s.signal).steps.push(() => {
        const { reason } = s.signal;
        stop?.(); no(reason);
        if (b.stream) streams.handled(streams.cancelStream(b.stream, reason));
        if (got && !got.used && got.bytes?.length) bodyStream(got);
        got?.stream?.controller.fail(reason);
      });
      if (b.stream) consume(r, 'fetch').then((x) => send(x.bytes), no); else send(b.bytes);
    });
  },
});

class XMLHttpRequestEventTarget extends EventTarget { constructor(key) { secret(key); super(); } }
N.handlers(XMLHttpRequestEventTarget.prototype, ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']);
expose('XMLHttpRequestEventTarget', XMLHttpRequestEventTarget);
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
expose('XMLHttpRequestUpload', XMLHttpRequestUpload);
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  #state = 0; #method; #parts; #headers = []; #type = ''; #timeout = 0; #credentials = false; #mime = null;
  #sent = false; #r = null; #bytes = null; #cached; #stop = null; #timer = 0; #upload = new XMLHttpRequestUpload(SECRET); #sync = false;
  constructor() { super(SECRET); }
  get readyState() { return this.#state; }
  get timeout() { return this.#timeout; } set timeout(v) { this.#timeout = Number(v) || 0; }
  get withCredentials() { return this.#credentials; } set withCredentials(v) { this.#credentials = !!v; }
  get upload() { return this.#upload; }
  get responseURL() { return this.#r?.url ?? ''; }
  get status() { return this.#r?.status ?? 0; }
  get statusText() { return STATUS[this.status] ?? ''; }
  get responseType() { return this.#type; }
  set responseType(v) {
    if (this.#state >= 3) throw error('InvalidStateError', "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.");
    v = `${v}`;
    if (['', 'arraybuffer', 'blob', 'document', 'json', 'text'].includes(v)) this.#type = v;
  }
  open(method, url, async = true) {
    need(arguments, 2, 'open', 'XMLHttpRequest');
    method = `${method}`;
    if (!TOKEN.test(method)) throw error('SyntaxError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' is not a valid HTTP method.`);
    if (/^(CONNECT|TRACE|TRACK)$/i.test(method)) throw error('SecurityError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' HTTP method is unsupported.`);
    const parts = N.resolve(usv(url));
    if (!parts) throw error('SyntaxError', "Failed to execute 'open' on 'XMLHttpRequest': Invalid URL");
    this.#stop?.(); clearTimeout(this.#timer);
    this.#method = /^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/i.test(method) ? method.toUpperCase() : method;
    this.#parts = parts; this.#headers = []; this.#sent = false; this.#r = null; this.#bytes = null; this.#cached = undefined; this.#sync = !async;
    this.#to(1);
  }
  #to(state) { this.#state = state; N.fire(this, 'readystatechange'); }
  #progress(target, kind, loaded = 0, total = 0) { N.fire(target, new ProgressEvent(kind, { lengthComputable: total > 0, loaded, total })); }
  setRequestHeader(name, value) {
    need(arguments, 2, 'setRequestHeader', 'XMLHttpRequest');
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.");
    name = `${name}`.toLowerCase(); value = `${value}`.trim();
    if (!TOKEN.test(name) || /[\0\r\n]/.test(value)) throw error('SyntaxError', `Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '${name}' is not a valid HTTP header field name.`);
    if (isForbidden(name)) { N.log('error', `Refused to set unsafe header "${name}"`); return; }
    const old = this.#headers.find((h) => h[0] === name);
    if (old) old[1] += `, ${value}`; else this.#headers.push([name, value]);
  }
  overrideMimeType(type) { this.#mime = `${type}`; }
  send(body = null) {
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
    let bytes = null;
    if (this.#method !== 'GET' && this.#method !== 'HEAD' && body != null) {
      const isDoc = body instanceof Document;
      const b = toBody(isDoc ? N.serializeXML(body) : body);
      const type = isDoc ? 'application/xml;charset=UTF-8' : b.type;
      bytes = b.bytes;
      const own = this.#headers.find((h) => h[0] === 'content-type');
      if (!own && type) this.#headers.push(['content-type', type]);
    }
    this.#sent = true;
    if (!this.#sync) this.#progress(this, 'loadstart');
    if (bytes && !this.#sync) this.#progress(this.#upload, 'loadstart', 0, bytes.length);
    if (this.#state !== 1 || !this.#sent) return;
    if (this.#timeout) this.#timer = setTimeout(() => this.#end('timeout'), this.#timeout);
    if (this.#sync) return this.#now(bytes);
    this.#stop = load({ parts: this.#parts, method: this.#method, headers: this.#headers, body: bytes, credentials: this.#credentials ? 'include' : 'same-origin' }, (err, r) => {
      if (err) return this.#end('error');
      if (bytes) for (const k of ['progress', 'load', 'loadend']) this.#progress(this.#upload, k, bytes.length, bytes.length);
      this.#r = r;
      this.#to(2);
      if (this.#state !== 2) return;
      this.#bytes = r.bytes ?? new Uint8Array(0);
      const n = this.#bytes.length;
      this.#to(3);
      if (this.#state !== 3) return;
      this.#progress(this, 'progress', n, n);
      this.#finish(); this.#state = 4;
      N.fire(this, 'readystatechange');
      this.#progress(this, 'load', n, n);
      this.#progress(this, 'loadend', n, n);
    });
  }
  /** The synchronous kind, which has hardly any events. */
  #now(bytes) {
    let failed = false;
    load({ sync: true, parts: this.#parts, method: this.#method, headers: this.#headers, body: bytes, credentials: this.#credentials ? 'include' : 'same-origin' }, (err, r) => {
      if (err) { failed = true; return; }
      this.#r = r; this.#bytes = r.bytes ?? new Uint8Array(0);
    });
    this.#finish(); this.#state = 4;
    if (failed) { this.#r = null; throw error('NetworkError', `Failed to execute 'send' on 'XMLHttpRequest': Failed to load '${this.#parts[HREF]}'.`); }
    N.fire(this, 'readystatechange');
    const n = this.#bytes.length;
    this.#progress(this, 'load', n, n); this.#progress(this, 'loadend', n, n);
  }
  #finish() { clearTimeout(this.#timer); this.#stop = null; this.#sent = false; }
  #end(kind) {
    this.#stop?.(); this.#finish(); this.#r = null; this.#bytes = null;
    this.#to(4);
    this.#progress(this, kind); this.#progress(this, 'loadend');
  }
  abort() {
    if (this.#stop) this.#end('abort');
    if (this.#state === 4) this.#state = 0;
    this.#r = null; this.#bytes = null;
  }
  getResponseHeader(name) { name = `${name}`.toLowerCase(); const l = (this.#r?.headers ?? []).filter((h) => h[0] === name); return l.length ? l.map((h) => h[1]).join(', ') : null; }
  getAllResponseHeaders() {
    if (!this.#r) return '';
    const names = [...new Set(this.#r.headers.map((h) => h[0]))].sort();
    return names.map((n) => `${n}: ${this.getResponseHeader(n)}\r\n`).join('');
  }
  #contentType() { return this.#mime ?? this.getResponseHeader('content-type') ?? ''; }
  get responseText() {
    if (this.#type !== '' && this.#type !== 'text') throw error('InvalidStateError', `Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '${this.#type}').`);
    return this.#bytes ? N.decodeText(this.#bytes, this.#contentType()) : '';
  }
  get responseXML() {
    if (this.#type !== '' && this.#type !== 'document') throw error('InvalidStateError', `Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '${this.#type}').`);
    return this.#document(this.#type === 'document');
  }
  #document(html) {
    if (this.#state !== 4 || !this.#bytes) return null;
    if (this.#cached !== undefined) return this.#cached;
    const type = this.#contentType().toLowerCase(), text = N.decodeText(this.#bytes, type);
    let d = null;
    if (type.startsWith('text/html')) d = html ? N.parseHTML(text) : null;
    else if (!type || /[/+]xml/.test(type)) { d = N.parseXML(text, type.split(';')[0].trim() || 'text/xml'); if (typeof d === 'string') d = null; }
    if (d) N.documentUrl(d, this.responseURL);
    return this.#cached = d;
  }
  get response() {
    if (this.#type === '' || this.#type === 'text') return this.responseText;
    if (this.#state !== 4 || !this.#bytes) return null;
    if (this.#type === 'document') return this.#document(true);
    if (this.#cached === undefined) switch (this.#type) {
      case 'arraybuffer': this.#cached = this.#bytes.slice().buffer; break;
      case 'blob': this.#cached = new Blob(SECRET, { bytes: this.#bytes, type: this.#contentType() }); break;
      case 'json': try { this.#cached = JSON.parse(decodeUtf8(this.#bytes)); } catch { this.#cached = null; }
    }
    return this.#cached;
  }
}
constants(XMLHttpRequest, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });
N.handlers(XMLHttpRequest.prototype, ['readystatechange']);
expose('XMLHttpRequest', XMLHttpRequest);

class EventSource extends EventTarget {
  #url; #state = 0; #stop = null; #last = ''; #credentials; #timer = 0; #wait = 3000;
  constructor(url, init = {}) { super(); const p = N.resolve(usv(url)); if (!p) throw error('SyntaxError', `Failed to construct 'EventSource': Cannot open an EventSource to '${url}'. The URL is invalid.`); this.#url = p[HREF]; this.#credentials = !!init?.withCredentials; this.#connect(); }
  get url() { return this.#url; } get readyState() { return this.#state; } get withCredentials() { return this.#credentials; }
  #connect() {
    const headers = [['accept', 'text/event-stream'], ['cache-control', 'no-cache']];
    if (this.#last) headers.push(['last-event-id', this.#last]);
    this.#stop = load({ parts: N.url(this.#url), method: 'GET', headers, body: null, credentials: this.#credentials ? 'include' : 'same-origin', cache: 'no-store', live: true }, (err, r) => {
      if (this.#state === 2) return;
      if (err || r.status !== 200 || !r.headers.some((h) => h[0] === 'content-type' && h[1].startsWith('text/event-stream'))) { this.#state = err ? 0 : 2; N.fire(this, 'error'); if (err) this.#again(); return; }
      this.#state = 1; N.fire(this, 'open');
      const text = new TextDecoder(), from = N.url(r.url)[ORIGIN];
      let rest = '', data = null, kind = '', id = this.#last, skip = false;
      const line = (l) => {
        if (l === '') {
          this.#last = id;
          if (data !== null) N.fire(this, new MessageEvent(kind || 'message', { data, origin: from, lastEventId: id }));
          data = null; kind = '';
          return;
        }
        const i = l.indexOf(':'), k = i < 0 ? l : l.slice(0, i), v = i < 0 ? '' : l.slice(l[i + 1] === ' ' ? i + 2 : i + 1);
        if (k === 'data') data = data === null ? v : `${data}\n${v}`;
        else if (k === 'event') kind = v;
        else if (k === 'id') { if (!v.includes('\0')) id = v; }
        else if (k === 'retry' && /^[0-9]+$/.test(v)) this.#wait = Number(v);
      };
      const end = () => { if (this.#state === 2) return; this.#state = 0; N.fire(this, 'error'); if (this.#state === 0) this.#again(); };
      streams.readEach(r.stream ?? streams.bytesStream(r.bytes), {
        chunk: (b) => {
          let s = text.decode(b, { stream: true });
          if (skip && s) { if (s[0] === '\n') s = s.slice(1); skip = false; }
          const lines = (rest + s).split(/\r\n|\n|\r/);
          skip = s.endsWith('\r');
          rest = lines.pop();
          for (const l of lines) { if (this.#state === 2) return; line(l); }
        },
        close: end, error: end,
      });
    });
  }
  #again() { this.#timer = setTimeout(() => this.#connect(), this.#wait); }
  close() { this.#state = 2; this.#stop?.(); clearTimeout(this.#timer); }
}
constants(EventSource, { CONNECTING: 0, OPEN: 1, CLOSED: 2 });
N.handlers(EventSource.prototype, ['open', 'message', 'error']);
expose('EventSource', EventSource);

const liveSockets = new Set(); // Connections stay while something can still come from them.
class WebSocket extends EventTarget {
  #url; #id; #origin; #state = 0; #type = 'blob'; #protocol = ''; #unsent = 0;
  constructor(url, protocols = []) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
    super();
    url = usv(url);
    const list = protocols !== null && typeof protocols === 'object' && callable(protocols[Symbol.iterator]) ? [...protocols].map((p) => `${p}`) : [`${protocols}`];
    const p = N.url(url, N.baseUrl());
    if (!p) throw error('SyntaxError', `Failed to construct 'WebSocket': The URL '${url}' is invalid.`);
    const u = new URL(p[HREF]);
    if (u.protocol === 'http:') u.protocol = 'ws:'; else if (u.protocol === 'https:') u.protocol = 'wss:';
    if (u.protocol !== 'ws:' && u.protocol !== 'wss:') throw error('SyntaxError', `Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${u.protocol.slice(0, -1)}' is not allowed.`);
    if (u.href.includes('#')) throw error('SyntaxError', `Failed to construct 'WebSocket': The URL contains a fragment identifier ('${u.hash.slice(1)}'). Fragment identifiers are not allowed in WebSocket URLs.`);
    for (const x of list) if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(x)) throw error('SyntaxError', `Failed to construct 'WebSocket': The subprotocol '${x}' is invalid.`);
    if (new Set(list).size !== list.length) throw error('SyntaxError', "Failed to construct 'WebSocket': The subprotocol list contains duplicates.");
    this.#url = u.href; this.#origin = u.origin;
    liveSockets.add(this);
    this.#id = N.socket(u.href, list, (kind, a, reason, wasClean) => {
      switch (kind) {
        case 'open': if (this.#state !== 0) return; this.#state = 1; this.#protocol = a; N.fire(this, 'open'); break;
        case 'text': case 'binary':
          if (this.#state !== 1) return;
          N.fire(this, new MessageEvent('message', { data: kind === 'text' ? a : this.#type === 'blob' ? new Blob([a]) : a, origin: this.#origin }));
          break;
        case 'close': {
          this.#state = 3; liveSockets.delete(this);
          if (!wasClean) N.fire(this, 'error');
          N.fire(this, new global.CloseEvent('close', { code: a, reason, wasClean }));
        }
      }
    });
  }
  get url() { return this.#url; } get readyState() { return this.#state; } get bufferedAmount() { return N.socketBuffered(this.#id) + this.#unsent; }
  get extensions() { return ''; } get protocol() { return this.#protocol; }
  get binaryType() { return this.#type; } set binaryType(v) { v = `${v}`; if (v === 'blob' || v === 'arraybuffer') this.#type = v; }
  send(data) {
    if (arguments.length === 0) throw new TypeError("Failed to execute 'send' on 'WebSocket': 1 argument required, but only 0 present.");
    if (this.#state === 0) throw error('InvalidStateError', "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.");
    const b = data instanceof Blob ? blobBytes(data) : N.kind(data) === 'buffer' || N.kind(data) === 'view' ? data : usv(data);
    if (this.#state === 1) N.socketSend(this.#id, b);
    else this.#unsent += typeof b === 'string' ? encodeText(b).length : b.byteLength;
  }
  close(code = undefined, reason = undefined) {
    if (code !== undefined) {
      code = Math.max(0, Math.min(65535, Math.round(+code) || 0));
      if (code !== 1000 && !(code >= 3000 && code <= 4999)) throw error('InvalidAccessError', `Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. ${code} is neither.`);
    }
    if (reason !== undefined) {
      reason = usv(reason);
      if (encodeText(reason).length > 123) throw error('SyntaxError', "Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.");
    }
    if (this.#state >= 2) return;
    this.#state = 2;
    N.socketClose(this.#id, code ?? (reason ? 1000 : undefined), reason ?? '');
  }
}
Object.defineProperty(WebSocket, 'length', { value: 1, configurable: true });
constants(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
N.handlers(WebSocket.prototype, ['open', 'message', 'error', 'close']);
expose('WebSocket', WebSocket);

// ---- content security policy --------------------------------------------

const VIOLATION = { documentURI: '', referrer: '', blockedURI: '', violatedDirective: '', effectiveDirective: '', originalPolicy: '', sourceFile: '', sample: '', disposition: 'enforce', statusCode: 0, lineNumber: 0, columnNumber: 0 };
class SecurityPolicyViolationEvent extends Event {
  #v;
  constructor(type, init = {}) {
    need(arguments, 1, 'constructor', 'SecurityPolicyViolationEvent');
    super(type, init);
    init ??= {};
    this.#v = { ...VIOLATION };
    for (const [k, d] of Object.entries(VIOLATION)) if (init[k] !== undefined) this.#v[k] = typeof d === 'number' ? init[k] >>> 0 : `${init[k]}`;
    if (!['enforce', 'report'].includes(this.#v.disposition)) throw new TypeError(`Failed to construct 'SecurityPolicyViolationEvent': The provided value '${init.disposition}' is not a valid enum value of type SecurityPolicyViolationEventDisposition.`);
  }
  get documentURI() { return this.#v.documentURI; }
  get referrer() { return this.#v.referrer; }
  get blockedURI() { return this.#v.blockedURI; }
  get violatedDirective() { return this.#v.violatedDirective; }
  get effectiveDirective() { return this.#v.effectiveDirective; }
  get originalPolicy() { return this.#v.originalPolicy; }
  get sourceFile() { return this.#v.sourceFile; }
  get sample() { return this.#v.sample; }
  get disposition() { return this.#v.disposition; }
  get statusCode() { return this.#v.statusCode; }
  get lineNumber() { return this.#v.lineNumber; }
  get columnNumber() { return this.#v.columnNumber; }
}
expose('SecurityPolicyViolationEvent', SecurityPolicyViolationEvent);
register('violated', (node, reportOnly, directive, blockedURI, originalPolicy, sample, documentURI, referrer, sourceFile, group, reports, lineNumber, columnNumber, statusCode) => {
  const disposition = reportOnly ? 'report' : 'enforce';
  const init = { documentURI, referrer, blockedURI, violatedDirective: directive, effectiveDirective: directive, originalPolicy, sourceFile, sample, disposition, statusCode, lineNumber, columnNumber };
  N.fire(node ?? global.document ?? global, new SecurityPolicyViolationEvent('securitypolicyviolation', { ...init, bubbles: true, composed: true }));
  if (!reports.length) return;
  const report = { 'document-uri': documentURI, referrer, 'violated-directive': directive, 'effective-directive': directive, 'original-policy': originalPolicy, disposition, 'blocked-uri': blockedURI, 'status-code': statusCode, 'script-sample': sample };
  if (sourceFile) Object.assign(report, { 'source-file': sourceFile, 'line-number': lineNumber, 'column-number': columnNumber });
  const body = N.utf8 ? N.utf8(JSON.stringify({ 'csp-report': report })) : new TextEncoder().encode(JSON.stringify({ 'csp-report': report }));
  for (const u of reports) {
    const parts = N.resolve(u);
    if (parts) load({ parts, method: 'POST', headers: [['content-type', 'application/csp-report']], body, mode: 'no-cors', credentials: 'same-origin', quiet: true }, () => {});
  }
});
