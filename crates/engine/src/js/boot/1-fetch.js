// ---- fetching ------------------------------------------------------------

const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
const FORBIDDEN = new Set(['accept-charset', 'accept-encoding', 'access-control-request-headers', 'access-control-request-method', 'connection', 'content-length', 'cookie', 'cookie2', 'date', 'dnt', 'expect', 'host', 'keep-alive', 'origin', 'referer', 'set-cookie', 'te', 'trailer', 'transfer-encoding', 'upgrade', 'via']);
const isForbidden = (n) => FORBIDDEN.has(n) || n.startsWith('sec-') || n.startsWith('proxy-');
/** Headers that would let a page use a method that it must not. */
const isOverride = (n, v) => /^x-(http-method|http-method-override|method-override)$/.test(n) && v.split(',').some((m) => /^(connect|trace|track)$/i.test(m.trim()));
/** The text of a ByteString. */
const byteText = (v) => {
  v = `${v}`;
  if (/[^\0-\xff]/.test(v)) throw new TypeError('Cannot convert argument to a ByteString because it has a character whose value is greater than 255.');
  return v;
};
/** Whether another site can get a header without being asked first. */
const isSafe = ([n, v]) => {
  if (v.length > 128) return false;
  switch (n) {
    case 'accept': return !UNSAFE.test(v);
    case 'accept-language': case 'content-language': return /^[0-9A-Za-z *,\-.;=]*$/.test(v);
    case 'content-type': return !UNSAFE.test(v) && /^[\t\n\r ]*(application\/x-www-form-urlencoded|multipart\/form-data|text\/plain)[\t\n\r ]*(;|$)/i.test(v);
    case 'range': return /^bytes=\d+-\d*$/.test(v) && !(/-\d/.test(v) && Number(v.split('-')[1]) < Number(v.slice(6).split('-')[0]));
  }
  return false;
};
const UNSAFE = /[\0-\x08\x0a-\x1f"():<>?@[\\\]{}\x7f]/;
const SAFELISTED = new Set(['accept', 'accept-language', 'content-language', 'content-type']);
/** Names and values of the init of headers, before any of them is looked at. */
function headerPairs(init) {
  if (init === null || typeof init !== 'object' && !callable(init)) throw new TypeError("Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.");
  const out = [], iterate = init[Symbol.iterator];
  if (iterate !== undefined && iterate !== null) {
    for (const p of init) out.push(sequence(p).map(byteText));
    if (out.some((l) => l.length !== 2)) throw new TypeError("Failed to construct 'Headers': Invalid value");
  } else for (const k of Reflect.ownKeys(init)) if (Object.getOwnPropertyDescriptor(init, k)?.enumerable) { const n = byteText(k); out.push([n, byteText(init[k])]); }
  return out;
}
let headerList, newHeaders, headerGuard;
/** Its list has names in lower case, values, and names as they were written. */
class Headers {
  #list = []; #guard = 'none';
  static {
    headerList = HOME.headerList = (h) => #list in h ? h.#list : homeOf(h).headerList(h);
    headerGuard = HOME.headerGuard = (h) => #list in h ? h.#guard : homeOf(h).headerGuard(h);
    newHeaders = (list, guard) => { const h = new Headers(); h.#list = list; h.#guard = guard; return h; };
  }
  constructor(init = undefined) { if (init !== undefined) for (const [k, v] of headerPairs(init)) this.append(k, v); }
  /** Gives nothing for one that the page must not change. */
  #check(name, value) {
    name = byteText(name); value = value.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (!TOKEN.test(name)) throw new TypeError(`Failed to execute on 'Headers': Invalid name`);
    if (/[\0\r\n]/.test(value)) throw new TypeError(`Failed to execute on 'Headers': Invalid value`);
    const n = name.toLowerCase();
    switch (this.#guard) {
      case 'immutable': throw new TypeError('Headers are immutable');
      case 'request': case 'no-cors': if (isForbidden(n) || isOverride(n, value)) return null; break;
      case 'response': if (n === 'set-cookie' || n === 'set-cookie2') return null;
    }
    return [n, value, name];
  }
  #changed() { if (this.#guard === 'no-cors') this.#list = this.#list.filter((h) => h[0] !== 'range'); }
  append(name, value) {
    need(arguments, 2, 'append', 'Headers');
    const h = this.#check(name, byteText(value));
    if (!h) return;
    if (this.#guard === 'no-cors') { const old = this.get(h[0]); if (!SAFELISTED.has(h[0]) || !isSafe([h[0], old === null ? h[1] : `${old}, ${h[1]}`])) return; }
    this.#list.push(h);
    this.#changed();
  }
  delete(name) {
    need(arguments, 1, 'delete', 'Headers');
    const h = this.#check(name, '');
    if (!h || this.#guard === 'no-cors' && !SAFELISTED.has(h[0]) && h[0] !== 'range' || !this.has(name)) return;
    this.#list = this.#list.filter((x) => x[0] !== h[0]);
    this.#changed();
  }
  get(name) {
    need(arguments, 1, 'get', 'Headers');
    name = byteText(name);
    if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'get' on 'Headers': Invalid name");
    const n = name.toLowerCase(), l = this.#list.filter((h) => h[0] === n);
    return l.length ? l.map((h) => h[1]).join(', ') : null;
  }
  getSetCookie() { return this.#list.filter((h) => h[0] === 'set-cookie').map((h) => h[1]); }
  has(name) {
    need(arguments, 1, 'has', 'Headers');
    name = byteText(name);
    if (!TOKEN.test(name)) throw new TypeError("Failed to execute 'has' on 'Headers': Invalid name");
    const n = name.toLowerCase();
    return this.#list.some((h) => h[0] === n);
  }
  set(name, value) {
    need(arguments, 2, 'set', 'Headers');
    const h = this.#check(name, byteText(value));
    if (!h || this.#guard === 'no-cors' && !(SAFELISTED.has(h[0]) && isSafe(h))) return;
    const n = h[0], i = this.#list.findIndex((x) => x[0] === n);
    if (i < 0) this.#list.push(h);
    else { this.#list[i] = [n, h[1], this.#list[i][2]]; this.#list = this.#list.filter((x, k) => k <= i || x[0] !== n); }
    this.#changed();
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
  static { formData = HOME.formData = (f) => #list in f ? f.#list : homeOf(f).formData(f); }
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
    if (isA(value, 'Blob')) {
      if (!isA(value, 'File') || filename !== undefined) value = new File([value], filename ?? value.name ?? 'blob', { type: value.type });
    } else value = usv(value);
    return [usv(name), value];
  }
  append(name, value, filename = undefined) { need(arguments, 2, 'append', 'FormData'); this.#list.push(this.#entry(name, value, filename)); }
  delete(name) { need(arguments, 1, 'delete', 'FormData'); name = usv(name); this.#list = this.#list.filter((e) => e[0] !== name); }
  get(name) { need(arguments, 1, 'get', 'FormData'); name = usv(name); return this.#list.find((e) => e[0] === name)?.[1] ?? null; }
  getAll(name) { need(arguments, 1, 'getAll', 'FormData'); name = usv(name); return this.#list.filter((e) => e[0] === name).map((e) => e[1]); }
  has(name) { need(arguments, 1, 'has', 'FormData'); name = usv(name); return this.#list.some((e) => e[0] === name); }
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
  const list = [...form.getRootNode().querySelectorAll('*')].filter((e) => (/^(button|input|select|textarea)$/.test(e.localName) || N.isFace(e)) && N.formOwner(e) === form);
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
  if (isA(v, 'Blob')) return { bytes: blobBytes(v), type: v.type || null };
  if (N.kind(v) === 'buffer' || ArrayBuffer.isView(v)) return { bytes: viewBytes(v).slice(), type: null };
  if (isA(v, 'URLSearchParams')) return { bytes: encodeText(v), type: 'application/x-www-form-urlencoded;charset=UTF-8' };
  if (isA(v, 'FormData')) {
    const boundary = `----RustiumFormBoundary${uuid().replaceAll('-', '').slice(0, 16)}`;
    const esc = (s) => s.replace(/\n/g, '%0A').replace(/\r/g, '%0D').replace(/"/g, '%22');
    const parts = [];
    for (const [k, x] of formData(v)) {
      let head = `--${boundary}\r\nContent-Disposition: form-data; name="${esc(k.replace(/\r?\n|\r/g, '\r\n'))}"`;
      if (isA(x, 'Blob')) parts.push(encodeText(`${head}; filename="${esc(x.name)}"\r\nContent-Type: ${x.type || 'application/octet-stream'}\r\n\r\n`), blobBytes(x), encodeText('\r\n'));
      else parts.push(encodeText(`${head}\r\n\r\n${x.replace(/\r?\n|\r/g, '\r\n')}\r\n`));
    }
    parts.push(encodeText(`--${boundary}--\r\n`));
    return { bytes: join(parts), type: `multipart/form-data; boundary=${boundary}` };
  }
  return { bytes: encodeText(`${v}`), type: 'text/plain;charset=UTF-8' };
}
/** A MIME type with its parameters, or null. */
function parseMime(text) {
  const m = /^[\t\n\r ]*([!#$%&'*+\-.^_`|~0-9A-Za-z]+\/[!#$%&'*+\-.^_`|~0-9A-Za-z]+)[\t\n\r ]*(?:;|$)/.exec(text);
  if (!m) return null;
  const params = new Map(), next = /[\t\n\r ]*([^;=]*)(?:=(?:"((?:[^"\\]|\\[^])*)(?:"[^;]*|\\?$)|([^;]*)))?(?:;|$)/y;
  next.lastIndex = m[0].length;
  while (next.lastIndex < text.length) {
    const p = next.exec(text);
    if (!p) break;
    const name = p[1].toLowerCase(), value = p[2]?.replace(/\\([^])/g, '$1') ?? p[3]?.replace(/[\t\n\r ]+$/, '');
    if (value !== undefined && (value || p[2] !== undefined) && TOKEN.test(name) && !/[^\t\x20-\x7e\x80-\xff]/.test(value) && !params.has(name)) params.set(name, value);
  }
  return { essence: m[1].toLowerCase(), params };
}
const writeMime = (m) => m.essence + [...m.params].map(([k, v]) => `;${k}=${TOKEN.test(v) ? v : `"${v.replace(/["\\]/g, '\\$&')}"`}`).join('');
/** The type of a body by its headers: the last one that is valid counts. */
const typeOfBody = (headers) => {
  let m = null;
  for (const v of headers.get('content-type')?.match(/(?:"(?:[^"\\]|\\[^])*"?|[^",])+/g) ?? []) {
    const x = parseMime(v);
    if (!x || x.essence === '*/*') continue;
    if (m?.essence === x.essence && !x.params.has('charset') && m.params.has('charset')) x.params.set('charset', m.params.get('charset'));
    m = x;
  }
  return m ? writeMime(m) : '';
};
function parseMultipart(bytes, boundary) {
  const parts = `\r\n${N.latin1(bytes)}`.split(`\r\n--${boundary}`), out = new FormData(), bad = () => { throw new TypeError('Failed to fetch'); };
  if (parts.length < 2 || !/^--[\t ]*(\r\n|$)/.test(parts.at(-1)) || parts.slice(0, -1).some((p) => p.startsWith('--'))) bad();
  for (const part of parts.slice(1, -1)) {
    const at = /^[\t ]*\r\n/.exec(part)?.[0].length, i = part.indexOf('\r\n\r\n', at);
    if (at === undefined || i < 0) bad();
    const head = part.slice(at, i), body = part.slice(i + 4), about = /(?:^|\r\n)content-disposition:[\t ]*form-data([^\r\n]*)/i.exec(head)?.[1];
    const get = (k) => { const m = new RegExp(`;[\\t ]*${k}=(?:"([^"]*)"|([^;\\t ]*))`, 'i').exec(about); return m ? decodeUtf8(raw((m[1] ?? m[2]).replace(/%0A/gi, '\n').replace(/%0D/gi, '\r').replace(/%22/g, '"'))) : undefined; };
    if (about === undefined) bad();
    const name = get('name'), filename = get('filename');
    if (name === undefined) bad();
    if (filename === undefined) out.append(name, decodeUtf8(raw(body)));
    else out.append(name, new File([raw(body)], filename, { type: /(?:^|\r\n)content-type:[\t ]*([^\r\n]*)/i.exec(head)?.[1] ?? 'text/plain' }));
  }
  return out;
}
const raw = (s) => Uint8Array.from(s, (c) => c.charCodeAt(0));

/** Members of Request and Response that read the body. A body has bytes, or a
 * stream with the state of a readable stream, or neither. The stream of known
 * bytes is only made when someone asks for it. */
const bodies = (N.shared().bodies ??= new WeakMap());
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
  async blob() { return new Blob(SECRET, { bytes: (await consume(this, 'blob')).bytes, type: typeOfBody(this.headers) }); },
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

let requestState, newRequest;
const REQUEST_INIT = {
  __proto__: null,
  body: null, cache: ['default', 'no-store', 'reload', 'no-cache', 'force-cache', 'only-if-cached'], credentials: ['omit', 'same-origin', 'include'], duplex: ['half'],
  headers: null, integrity: null, keepalive: null, method: null, mode: ['navigate', 'same-origin', 'no-cors', 'cors'], priority: ['high', 'low', 'auto'],
  redirect: ['follow', 'error', 'manual'], referrer: null, referrerPolicy: ['', 'no-referrer', 'no-referrer-when-downgrade', 'same-origin', 'origin', 'strict-origin', 'origin-when-cross-origin', 'strict-origin-when-cross-origin', 'unsafe-url'], signal: null, window: null,
};
const POLICIES = new Set(REQUEST_INIT.referrerPolicy);
const CACHE_MODES = REQUEST_INIT.cache;
class Request {
  #r;
  static {
    requestState = HOME.requestState = (r) => #r in r ? r.#r : homeOf(r).requestState(r);
    newRequest = (state, bytes) => { const r = new Request('about:blank'); r.#r = state; bodies.set(r, { bytes }); return r; };
  }
  constructor(input, options = {}) {
    need(arguments, 1, 'constructor', 'Request');
    const wrong = (why) => { throw new TypeError(`Failed to construct 'Request': ${why}`); };
    if (options !== null && options !== undefined && typeof options !== 'object' && !callable(options)) wrong("The provided value is not of type 'RequestInit'.");
    const again = isA(input, 'Request');
    if (!again) input = usv(input);
    const init = { __proto__: null };
    for (const k in REQUEST_INIT) {
      let v = options?.[k];
      if (v === undefined) continue;
      if (REQUEST_INIT[k] && !REQUEST_INIT[k].includes(v = `${v}`)) wrong(`The provided value '${v}' is not a valid enum value of '${k}'.`);
      init[k] = v;
    }
    const from = again ? requestState(input) : null, isNew = Object.keys(init).length > 0;
    const parts = from ? from.parts : resolve(input);
    if (!from && (parts[USERNAME] || parts[PASSWORD])) wrong(`Request cannot be constructed from a URL that includes credentials: ${input}`);
    if (init.window !== undefined && init.window !== null) wrong('The window can only be null.');
    if (init.mode === 'navigate') wrong('Cannot construct a Request with a RequestInit whose mode member is set as "navigate".');
    let method = init.method !== undefined ? byteText(init.method) : from?.method ?? 'GET';
    if (!TOKEN.test(method)) wrong(`'${method}' is not a valid HTTP method.`);
    const upper = method.toUpperCase();
    if (/^(CONNECT|TRACE|TRACK)$/.test(upper)) wrong(`'${method}' HTTP method is unsupported.`);
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/.test(upper)) method = upper;
    const pick = (k, d) => init[k] !== undefined ? `${init[k]}` : from?.[k] ?? d;
    const mode = pick('mode', 'cors'), cache = pick('cache', 'default');
    if (cache === 'only-if-cached' && mode !== 'same-origin') wrong("'only-if-cached' can be set only with 'same-origin' mode");
    if (mode === 'no-cors' && !/^(GET|HEAD|POST)$/.test(method)) wrong(`'${method}' is unsupported in no-cors mode.`);
    if (init.signal !== undefined && init.signal !== null && !(typeof init.signal === 'object' && typeof init.signal.aborted === 'boolean')) wrong("member signal is not of type 'AbortSignal'.");
    const headers = newHeaders([], mode === 'no-cors' ? 'no-cors' : 'request');
    for (const [k, v, name] of init.headers !== undefined ? headerPairs(init.headers) : from ? headerList(from.headers) : []) headers.append(name ?? k, v);
    const signal = init.signal !== undefined ? init.signal : from?.signal;
    const follow = new AbortSignal(SECRET);
    if (signal) { if (signal.aborted) abortSignal(follow, signal.reason); else if (signal instanceof AbortSignal) signalState(signal).steps.push(() => abortSignal(follow, signal.reason)); else signal.addEventListener('abort', () => abortSignal(follow, signal.reason)); }
    this.#r = {
      parts, method, headers, signal: follow, mode, credentials: pick('credentials', 'same-origin'), cache,
      redirect: pick('redirect', 'follow'), referrer: isNew ? 'about:client' : from?.referrer ?? 'about:client', referrerPolicy: init.referrerPolicy ?? (isNew ? '' : from?.referrerPolicy ?? ''),
      integrity: pick('integrity', ''), reload: !isNew && from?.reload, back: !isNew && from?.back, keepalive: !!(init.keepalive ?? from?.keepalive), destination: '',
    };
    if (init.referrer !== undefined) {
      const text = usv(init.referrer), p = text && N.url(text, N.baseUrl());
      if (text && !p) wrong(`Referrer '${text}' is not a valid URL.`);
      this.#r.referrer = !text ? '' : p[HREF] === 'about:client' || p[ORIGIN] !== origin() ? 'about:client' : p[HREF];
    }
    let body = null;
    if (init.body !== undefined && init.body !== null) {
      if (method === 'GET' || method === 'HEAD') wrong('Request with GET/HEAD method cannot have body.');
      body = toBody(init.body);
      if (body.stream && init.duplex === undefined) throw new TypeError("Failed to construct 'Request': The `duplex` member must be specified for a request with a streaming body");
      if (body.stream && init.keepalive) throw new TypeError("Failed to construct 'Request': A request with a streaming body cannot be kept alive.");
      if (body.type && !headers.has('content-type')) headers.append('Content-Type', body.type);
    } else if (from) {
      const b = bodies.get(input);
      if ((b.bytes !== null || b.stream) && (method === 'GET' || method === 'HEAD')) wrong('Request with GET/HEAD method cannot have body.');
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
  get isHistoryNavigation() { return !!this.#r.back; }
  get isReloadNavigation() { return !!this.#r.reload; }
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
let newResponse, responseState;
class Response {
  #r = { type: 'default', url: '', status: 200, statusText: '', redirected: false };
  #headers = new Headers();
  static {
    responseState = HOME.responseState = (r) => #r in r ? r.#r : homeOf(r).responseState(r);
    newResponse = (r, headers, bytes, stream = null) => { const x = new Response(); x.#r = r; x.#headers = newHeaders(headers, 'immutable'); bodies.set(x, { bytes, stream }); return x; };
  }
  constructor(body = null, init = {}) {
    init ??= {};
    const status = init.status === undefined ? 200 : init.status & 65535;
    if (status < 200 || status > 599) throw new RangeError(`Failed to construct 'Response': The status provided (${init.status}) is outside the range [200, 599].`);
    this.#r.status = status; this.#r.statusText = init.statusText === undefined ? '' : byteText(init.statusText);
    if (/[^\t\x20-\x7e\x80-\xff]/.test(this.#r.statusText)) throw new TypeError("Failed to construct 'Response': Invalid statusText");
    this.#headers = newHeaders([], 'response');
    if (init.headers !== undefined) for (const [k, v] of headerPairs(init.headers)) this.#headers.append(k, v);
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
    r.#headers = newHeaders(list(), headerGuard(this.#headers));
    bodies.set(r, splitBody(this));
    return r;
  }
}
/** A response of what `load` gives. */
const madeOf = (x) => newResponse({ type: x.type, url: x.url, status: x.status, statusText: x.reason ?? STATUS[x.status] ?? '', redirected: x.redirected, inner: x.inner }, x.headers, x.bytes, x.stream);
extend(Response.prototype, bodyMembers);
expose('Response', Response);
/** The module in a response, or in what a promise for one gives. */
async function streamed(source, options, how) {
  const r = await source, fail = (why) => { throw new TypeError(`Failed to execute '${how}' on 'WebAssembly': ${why}`); };
  if (!bodies.has(r) || !isA(r, 'Response')) fail('An argument must be provided, which must be a Response or Promise<Response> object');
  if (!['basic', 'cors', 'default'].includes(r.type)) fail('Response is of a type that cannot be read');
  if (!r.ok) fail('HTTP status code is not ok');
  if ((r.headers.get('content-type') ?? '').toLowerCase() !== 'application/wasm') fail("Incorrect response MIME type. Expected 'application/wasm'.");
  return N.wasmCompile(await readAll(r), options, `WebAssembly.${how}()`);
}
const { WebAssembly: wasm } = global, readAll = (r) => Reflect.apply(bodyMembers.arrayBuffer, r, []), makeInstance = wasm.instantiate;
extend(wasm, {
  compileStreaming(source, options = undefined) { return streamed(source, options, 'compileStreaming'); },
  async instantiateStreaming(source, importObject = undefined, options = undefined) {
    if (importObject !== undefined && (typeof importObject !== 'object' && typeof importObject !== 'function' || importObject === null)) throw new TypeError("Failed to execute 'instantiateStreaming' on 'WebAssembly': The provided value is not of type 'object'.");
    const module = await streamed(source, options, 'instantiateStreaming');
    return { module, instance: await makeInstance(module, importObject) };
  },
});

/** Sends a request to the service worker, if there is one for it. */
let askService = null;
const EXPOSED = new Set(['cache-control', 'content-language', 'content-length', 'content-type', 'expires', 'last-modified', 'pragma']);
/** What other sites have allowed, and until when. */
const preflights = new Map();

/** One request with the rules that keep the data of other sites private.
 * Calls back with an error, or type, status, url, headers, and bytes. With
 * `live` there can be a stream in place of the bytes, and with `pour` a
 * function that takes who wants the parts. */
function load({ trusted = false, sync = false, parts, method, headers, body, mode = 'cors', credentials = 'same-origin', redirect = 'follow', cache = 'default', background = true, live = false, pour = false, media = false, quiet = false, initiator = 'fetch', destination = '', referrer, policy, integrity = '', force = false, ended }, done) {
  const first = parts[HREF], chain = [];
  if (integrity.trim()) live = false; else integrity = '';
  const began = N.now(), times = [], told = quiet || media || !/^https?:$/.test(parts[PROTOCOL]);
  const timing = () => { const t = told ? null : N.timing(); if (t) times.push(t); };
  let over = told;
  const recorded = (ok) => { ended?.(); ended = null; if (!over) { over = true; recordResource(first, initiator, mode !== 'no-cors', ok ? times : null, began, N.now()); } };
  let id = 0, stopped = false, feed = null, asked = null;
  const fail = (why) => { if (!stopped) { if (asked) preflights.delete(asked); recorded(false); done(why ?? 'Failed to fetch'); } };
  const self = origin(), later = sync ? (f) => f() : queueMicrotask;
  // `far` once it was at another origin, `tainted` if that sent it elsewhere.
  const step = (parts, method, body, hops, far, tainted) => {
    if (parts[PROTOCOL] === 'http:') parts = N.secured(parts[HREF]) ?? parts;
    chain.push(parts[HREF]);
    const request = (...a) => {
      const f = a.pop(), rest = [referrer, policy, hops ? first : undefined, chain.slice(0, -1)];
      if (!sync) return N.fetch(...a, f, ...rest);
      f(...N.fetchNow(...a, null, ...rest));
      return 0;
    };
    const scheme = parts[PROTOCOL];
    const local = scheme === 'data:' || scheme === 'blob:' && parts[ORIGIN] === self;
    if (scheme === 'blob:' && !local || scheme === 'about:') return later(() => fail());
    const cross = !local && (far || parts[ORIGIN] !== self || self === 'null'), me = tainted ? 'null' : self;
    if (cross && (mode === 'same-origin' || mode === 'no-cors' && redirect !== 'follow' || mode === 'cors' && hops && (parts[USERNAME] || parts[PASSWORD]))) return later(() => fail());
    const cookies = credentials === 'include' || credentials === 'same-origin' && !cross;
    const checked = cross && mode === 'cors';
    const list = [];
    for (const [n, v, name = n] of headers) { const old = list.find((h) => h[2] === n); if (old) old[1] += `, ${v}`; else list.push([name, v, n]); }
    if (!list.some((h) => h[2] === 'accept')) list.push(['Accept', '*/*', 'accept']);
    const extra = [];
    if (cross && mode === 'cors') extra.push(['Origin', me]);
    else if (method !== 'GET' && method !== 'HEAD' && !local) extra.push(['Origin', mode === 'cors' || tainted ? me : N.originTo(parts[HREF], policy)]);
    extra.push(['sec-fetch-dest', destination || 'empty'], ['sec-fetch-mode', mode]);
    const allowed = (h) => { const o = h.get('access-control-allow-origin'); return o === me || o === '*' && !cookies ? !cookies || h.get('access-control-allow-credentials') === 'true' : false; };
    const go = () => {
      id = request(parts[HREF], method, [...list, ...extra].flatMap((h) => h.slice(0, 2)), body, (cookies ? 0 : 1) | 2 | (live && (media || mode !== 'no-cors') ? 8 : 0) | CACHE_MODES.indexOf(cache) << 4 | (quiet ? 256 : 0) | (media ? 512 : 0), (err, status, url, pairs, buffer, more) => {
        if (stopped) return;
        if (feed) { if (err || !status) { timing(); recorded(!err); } return feed(err, status); }
        if (err) return fail(err);
        timing();
        const h = [];
        let reason = local ? 'OK' : '', from = '';
        for (let i = 0; i < pairs.length; i += 2) if (pairs[i] === ':reason') reason = pairs[i + 1]; else if (pairs[i] === ':referrer') from = pairs[i + 1]; else if (pairs[i][0] !== ':') h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
        const all = newHeaders(h, 'none');
        const location = all.get('location');
        if (checked && !allowed(all)) {
          N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy.`);
          return fail('refused');
        }
        const moved = [301, 302, 303, 307, 308].includes(status);
        if (moved && redirect === 'error') return fail();
        if (moved && redirect === 'manual') { recorded(true); return done(null, { type: 'opaqueredirect', status: 0, url: parts[HREF], headers: [], bytes: null, redirected: false, reason: '', inner: { status, reason, url: parts[HREF], headers: h, bytes: null } }); }
        if (moved && location !== null) {
          const next = N.url(location, parts[HREF]);
          if (mode === 'cors' && next && (cross || next[ORIGIN] !== self) && (next[USERNAME] || next[PASSWORD])) return fail();
          if (!next || hops >= 20 || !/^https?:$/.test(next[PROTOCOL])) return fail();
          if (!next[HASH] && parts[HASH]) { const n = N.setUrlPart(next[HREF], 'hash', parts[HASH]); if (n) next.splice(0, next.length, ...n); }
          const told = (all.get('referrer-policy') ?? '').split(',').map((x) => x.trim().toLowerCase()).filter((x) => x && POLICIES.has(x)).pop();
          if (told) policy = told;
          // What was sent is all that the next one can know.
          referrer = from;
          const get = status === 303 && method !== 'HEAD' && method !== 'GET' || (status === 301 || status === 302) && method === 'POST';
          const away = next[ORIGIN] !== parts[ORIGIN];
          headers = headers.filter((h) => !(get && /^content-(encoding|language|location|type|length)$/.test(h[0]) || away && h[0] === 'authorization'));
          return step(next, get ? 'GET' : method, get ? null : body, hops + 1, cross, tainted || away && parts[ORIGIN] !== self);
        }
        const bytes = more ? null : new Uint8Array(buffer);
        if (!more) recorded(true);
        // Pages do not get to see this, whatever site it is from.
        if (integrity && (cross && mode === 'no-cors' || !N.isIntact(integrity, bytes))) {
          N.log('error', `Failed to find a valid digest in the 'integrity' attribute for resource '${parts[HREF]}'. The resource has been blocked.`);
          return fail();
        }
        if (media) return done(null, { status, bytes, feed: more ? (f) => { feed = f; } : null });
        if (more && pour) feed = () => {};
        const stream = more && !pour ? streams.createBytes({ cancel() { stopped = true; N.abort(id); return streams.nothing(); } }) : null;
        if (stream) feed = (err, buffer) => {
          const c = stream.controller;
          if (stream.state !== 'readable') return;
          if (err) c.fail(new TypeError('network error'));
          else if (buffer) c.enqueue(new Uint8Array(buffer));
          else { c.close(); if (c.pulls.length) c.respond(0); }
        };
        if (cross && mode === 'no-cors') return done(null, { type: 'opaque', status: 0, url: '', headers: [], bytes: null, redirected: false, bytesFor: bytes, reason: '', inner: { status, reason, url: parts[HREF], headers: h, bytes } });
        let seen = h.filter((x) => x[0] !== 'set-cookie' && x[0] !== 'set-cookie2');
        if (cross) {
          const more = (all.get('access-control-expose-headers') ?? '').toLowerCase().split(',').map((x) => x.trim());
          seen = seen.filter((x) => EXPOSED.has(x[0]) || more.includes(x[0]) || more.includes('*') && !cookies);
        }
        const empty = method === 'HEAD' || [101, 204, 205, 304].includes(status);
        done(null, { type: cross ? 'cors' : 'basic', status, reason, url: parts[HREF].split('#')[0], pour: more && pour ? (f) => { feed = f; } : null, headers: seen, bytes: empty ? null : bytes, stream: empty ? null : stream, redirected: hops > 0 });
      });
    };
    const safe = headers.filter(isSafe), size = safe.reduce((n, h) => n + h[1].length, 0);
    const unsafe = [...new Set((size > 1024 ? headers : headers.filter((h) => !isSafe(h))).map((h) => h[0]))].sort();
    if (!checked || trusted || !force && /^(GET|HEAD|POST)$/.test(method) && !unsafe.length) return go();
    const suits = (p) => (/^(GET|HEAD|POST)$/.test(method) || p.methods.includes(method) || p.methods.includes('*') && !cookies)
      && unsafe.every((n) => p.names.includes(n) || p.names.includes('*') && !cookies && n !== 'authorization');
    const key = `${cookies} ${me} ${parts[HREF].split('#')[0]}`, known = preflights.get(key);
    if (known && known.until > N.now() && suits(known)) { asked = key; return go(); }
    // Ask the other site first.
    const ask = ['accept', '*/*', 'origin', me, 'sec-fetch-dest', 'empty', 'sec-fetch-mode', 'cors', 'access-control-request-method', method];
    if (unsafe.length) ask.push('access-control-request-headers', unsafe.join(','));
    id = request(parts[HREF], 'OPTIONS', ask, null, 3, (err, status, url, pairs) => {
      if (stopped) return;
      const h = [];
      if (!err) for (let i = 0; i < pairs.length; i += 2) h.push([pairs[i].toLowerCase(), pairs[i + 1]]);
      const all = newHeaders(h, 'none');
      const list = (n) => (all.get(n) ?? '').split(',').map((x) => x.trim()).filter((x) => x);
      const age = /^\d+$/.exec(all.get('access-control-max-age') ?? '');
      const p = { methods: list('access-control-allow-methods'), names: list('access-control-allow-headers').map((x) => x.toLowerCase()), until: N.now() + (age ? Math.min(Number(age[0]), 7200) : 5) * 1000 };
      if (!err && status >= 200 && status < 300 && allowed(all) && [...p.methods, ...p.names].every((x) => TOKEN.test(x)) && suits(p)) {
        preflights.set(key, p); asked = key;
        return go();
      }
      N.log('error', `Access to fetch at '${parts[HREF]}' from origin '${self}' has been blocked by CORS policy: the preflight request was refused.`);
      fail();
    });
  };
  const direct = () => step(parts, method, body, 0, false, false);
  /** A service worker has answered: with null if it leaves it to the network. */
  const given = (l) => {
    if (stopped) return;
    if (l === null) return direct();
    if (!l) return fail();
    const x = readResponse(l), inner = x.inner ?? x;
    // The worker may have sent it elsewhere.
    const to = [301, 302, 303, 307, 308].includes(inner.status) ? inner.headers.find((h) => h[0].toLowerCase() === 'location') : null;
    if (to) {
      const from = inner.url || first;
      if (redirect === 'error') return fail();
      if (redirect === 'manual') return done(null, x.type === 'opaqueredirect' ? x : { type: 'opaqueredirect', status: 0, url: first, headers: [], bytes: null, redirected: false, reason: '', inner: { ...inner, url: from } });
      const next = N.url(to[1], from), get = inner.status === 303 && method !== 'HEAD' || inner.status < 303 && method === 'POST';
      if (!next || !/^https?:$/.test(next[PROTOCOL])) return fail();
      chain.push(first);
      return step(next, get ? 'GET' : method, get ? null : body, 1, parts[ORIGIN] !== self, false);
    }
    recorded(true);
    if (media) return done(null, { status: inner.status, bytes: inner.bytes ?? new Uint8Array(0), feed: null });
    if (integrity && !N.isIntact(integrity, x.bytes ?? new Uint8Array(0))) return fail();
    if (x.type !== 'opaque') x.url ||= first.split('#')[0];
    x.bytesFor = inner.bytes;
    done(null, x);
  };
  const packed = () => {
    const h = [...headers];
    if (!h.some((x) => x[0] === 'accept')) h.push(['accept', '*/*']);
    return [first, method, mode, credentials, cache, redirect, referrer ?? null, policy ?? '', integrity, false, destination, h.length, ...h.flatMap(([k, v, name = k]) => [name, v]), false, false];
  };
  if (quiet || !/^https?:$/.test(parts[PROTOCOL]) || !askService?.(packed(), body, sync, given)) direct();
  return () => { stopped = true; ended?.(); ended = null; N.abort(id); };
}

/** Sends something without caring for the answer, even if the page is gone. */
function errand({ parts, method, headers, body, mode, credentials, referrer = null, policy = null, initiator }) {
  const began = N.now(), list = headers.flatMap(([n, v, name = n]) => [name, v]);
  if (!headers.some((h) => h[0] === 'accept')) list.push('accept', '*/*');
  const size = body?.byteLength ?? 0; keptBytes += size;
  const done = (err) => {
    keptBytes -= size;
    const t = err ? null : N.timing();
    recordResource(parts[HREF], initiator, mode !== 'no-cors', t ? [t] : null, began, N.now());
  };
  if (!N.errand(parts[HREF], method, list, body, 0, done, referrer, policy, undefined, [], mode === 'cors', credentials)) keptBytes -= size;
}
/** Bytes that are on their way in requests that outlive the page. */
let keptBytes = 0;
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
        const size = s.keepalive ? bytes?.length ?? 0 : 0;
        if (size && keptBytes + size > 65536) return fail();
        keptBytes += size;
        stop = load({ ...s, ended: () => { keptBytes -= size; }, referrer: s.referrer === 'about:client' ? undefined : s.referrer, policy: s.referrerPolicy || undefined, headers: headerList(s.headers), body: bytes, live: true }, (err, x) => {
          if (err) return fail();
          const r = madeOf(x);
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

const fetchHere = global.fetch;

class XMLHttpRequestEventTarget extends EventTarget { constructor() { secret(arguments[0]); super(); } }
N.handlers(XMLHttpRequestEventTarget.prototype, ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']);
expose('XMLHttpRequestEventTarget', XMLHttpRequestEventTarget);
class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
expose('XMLHttpRequestUpload', XMLHttpRequestUpload);
class XMLHttpRequest extends XMLHttpRequestEventTarget {
  #state = 0; #method; #parts; #headers = []; #type = ''; #timeout = 0; #credentials = false; #mime = null;
  #sent = false; #r = null; #chunks = []; #cached; #stop = null; #timer = 0; #upload = new XMLHttpRequestUpload(SECRET); #sync = false;
  #run = 0; #began = 0; #total = 0; #uploading = false; #heard = false;
  constructor() { super(SECRET); }
  /** Pages must not wait with those that have a limit or a type. */
  #noWait(what) { if (this.#sync && N.isPage()) throw error('InvalidAccessError', `Failed to ${what} on 'XMLHttpRequest': Synchronous requests must not set a timeout or a response type.`); }
  get readyState() { return this.#state; }
  get timeout() { return this.#timeout; }
  set timeout(v) { this.#noWait("set the 'timeout' property"); this.#timeout = v >>> 0; if (this.#stop) this.#limit(); }
  #limit() {
    clearTimeout(this.#timer);
    if (this.#timeout) this.#timer = setTimeout(() => this.#end('timeout'), Math.max(0, this.#began + this.#timeout - N.now()));
  }
  get withCredentials() { return this.#credentials; }
  set withCredentials(v) {
    if (this.#state > 1 || this.#sent) throw error('InvalidStateError', "Failed to set the 'withCredentials' property on 'XMLHttpRequest': The value may only be set if the object's state is UNSENT or OPENED.");
    this.#credentials = !!v;
  }
  get upload() { return this.#upload; }
  get responseURL() { return this.#r?.url ?? ''; }
  get status() { return this.#r?.status ?? 0; }
  get statusText() { return this.#r?.reason ?? ''; }
  get responseType() { return this.#type; }
  set responseType(v) {
    v = `${v}`;
    if (!['', 'arraybuffer', 'blob', 'document', 'json', 'text'].includes(v) || v === 'document' && !N.isPage()) return;
    if (this.#state >= 3) throw error('InvalidStateError', "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.");
    this.#noWait("set the 'responseType' property");
    this.#type = v;
  }
  open(method, url, async = true, username = null, password = null) {
    need(arguments, 2, 'open', 'XMLHttpRequest');
    method = byteText(method); url = usv(url);
    if (username !== null) username = usv(username);
    if (password !== null) password = usv(password);
    if (!TOKEN.test(method)) throw error('SyntaxError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' is not a valid HTTP method.`);
    if (/^(CONNECT|TRACE|TRACK)$/i.test(method)) throw error('SecurityError', `Failed to execute 'open' on 'XMLHttpRequest': '${method}' HTTP method is unsupported.`);
    let parts = N.resolve(url);
    if (!parts) throw error('SyntaxError', "Failed to execute 'open' on 'XMLHttpRequest': Invalid URL");
    if (parts[HOST]) {
      if (username !== null) parts = N.setUrlPart(parts[HREF], 'username', username) || parts;
      if (password !== null) parts = N.setUrlPart(parts[HREF], 'password', password) || parts;
    }
    if (!async && N.isPage() && (this.#timeout || this.#type)) throw error('InvalidAccessError', "Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a timeout or a response type.");
    this.#run++;
    this.#stop?.(); this.#stop = null; clearTimeout(this.#timer);
    this.#method = /^(DELETE|GET|HEAD|OPTIONS|POST|PUT)$/i.test(method) ? method.toUpperCase() : method;
    this.#parts = parts; this.#headers = []; this.#sent = false; this.#heard = false; this.#r = null; this.#sync = !async;
    this.#clear();
    if (this.#state !== 1) this.#to(1);
  }
  #clear() { this.#chunks = []; this.#cached = undefined; this.#total = 0; }
  #body() { if (this.#chunks.length !== 1) this.#chunks = [join(this.#chunks)]; return this.#chunks[0]; }
  #to(state) { this.#state = state; N.fire(this, 'readystatechange'); }
  #progress(target, kind, loaded = 0, total = 0) { N.fire(target, new ProgressEvent(kind, { lengthComputable: total > 0, loaded, total })); }
  setRequestHeader(name, value) {
    need(arguments, 2, 'setRequestHeader', 'XMLHttpRequest');
    name = byteText(name); value = byteText(value);
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.");
    value = value.replace(/^[\t\n\r ]+|[\t\n\r ]+$/g, '');
    if (!TOKEN.test(name) || /[\0\r\n]/.test(value)) throw error('SyntaxError', `Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '${name}' is not a valid HTTP header field name.`);
    const n = name.toLowerCase();
    if (isForbidden(n) || isOverride(n, value)) { N.log('error', `Refused to set unsafe header "${name}"`); return; }
    const old = this.#headers.find((h) => h[0] === n);
    if (old) old[1] += `, ${value}`; else this.#headers.push([n, value, name]);
  }
  overrideMimeType(type) {
    need(arguments, 1, 'overrideMimeType', 'XMLHttpRequest');
    if (this.#state >= 3) throw error('InvalidStateError', "Failed to execute 'overrideMimeType' on 'XMLHttpRequest': MimeType cannot be overridden when the state is LOADING or DONE.");
    type = `${type}`.trim();
    this.#mime = parseMime(type) ? type : 'application/octet-stream';
  }
  send(body = null) {
    if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
    if (this.#sync && N.isPage() && !N.may('sync-xhr')) throw error('NetworkError', "Failed to execute 'send' on 'XMLHttpRequest': Synchronous requests are disabled by permissions policy.");
    let bytes = null;
    if (this.#method !== 'GET' && this.#method !== 'HEAD' && body != null) {
      const isDoc = typeof body === 'object' && body.nodeType === 9;
      const b = toBody(isDoc ? N.serializeXML(body) : streams.isReadable(body) ? `${body}` : body);
      if (this.#state !== 1 || this.#sent) throw error('InvalidStateError', "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
      const type = isDoc ? `${body.contentType === 'text/html' ? 'text/html' : 'application/xml'};charset=UTF-8` : b.type;
      bytes = b.bytes;
      const own = this.#headers.find((h) => h[0] === 'content-type');
      if (!own && type) this.#headers.push(['content-type', type, 'Content-Type']);
      else if (own && (isDoc || typeof body !== 'object' || body instanceof URLSearchParams)) {
        const m = parseMime(own[1]);
        if (m?.params.has('charset') && m.params.get('charset').toLowerCase() !== 'utf-8') { m.params.set('charset', 'UTF-8'); own[1] = writeMime(m); }
      }
    }
    const run = ++this.#run;
    this.#sent = true; this.#uploading = !!bytes; this.#heard = N.isHeard(this.#upload);
    const how = { initiator: 'xmlhttprequest', parts: this.#parts, method: this.#method, headers: this.#headers, body: bytes, credentials: this.#credentials ? 'include' : 'same-origin', force: this.#heard && this.#uploading && !this.#sync };
    if (this.#sync) return this.#now(how);
    const size = bytes?.length ?? 0;
    this.#progress(this, 'loadstart');
    if (this.#uploading && this.#heard) this.#progress(this.#upload, 'loadstart', 0, size);
    if (run !== this.#run || this.#state !== 1 || !this.#sent) return;
    this.#began = N.now();
    let n = 0, last = -Infinity, seen = -1;
    this.#stop = load({ ...how, live: true, pour: true }, (err, r) => {
      if (run !== this.#run) return;
      if (err) return this.#end('error');
      if (this.#uploading) {
        this.#uploading = false;
        if (this.#heard) for (const k of ['progress', 'load', 'loadend']) { this.#progress(this.#upload, k, size, size); if (run !== this.#run) return; }
      }
      this.#r = r;
      const get = (k) => r.headers.find((h) => h[0] === k)?.[1];
      this.#total = get('content-encoding') ? 0 : parseInt(get('content-length'), 10) || 0;
      this.#to(2);
      if (run !== this.#run) return;
      const chunk = (b) => {
        if (!b.length) return;
        this.#chunks.push(b); n += b.length;
        if (N.now() - last < 50) return;
        last = N.now();
        this.#to(3);
        if (run === this.#run) this.#progress(this, 'progress', seen = n, this.#total);
      };
      const close = () => {
        if (seen !== n) this.#progress(this, 'progress', n, this.#total);
        if (run !== this.#run) return;
        this.#finish();
        this.#to(4);
        if (run !== this.#run) return;
        this.#progress(this, 'load', n, this.#total);
        if (run !== this.#run) return;
        this.#progress(this, 'loadend', n, this.#total);
      };
      if (!r.pour) { if (r.bytes) chunk(r.bytes); if (run === this.#run) close(); return; }
      r.pour((err, buffer) => {
        if (run !== this.#run) return;
        if (err) this.#end('error');
        else if (buffer) chunk(new Uint8Array(buffer));
        else close();
      });
    });
    if (run === this.#run && this.#sent) this.#limit();
  }
  /** The synchronous kind, which has hardly any events. */
  #now(how) {
    let failed = false;
    load({ ...how, sync: true }, (err, r) => {
      if (err) { failed = true; return; }
      this.#r = r; this.#chunks = r.bytes ? [r.bytes] : [];
    });
    this.#finish(); this.#state = 4;
    if (failed) { this.#r = null; throw error('NetworkError', `Failed to execute 'send' on 'XMLHttpRequest': Failed to load '${this.#parts[HREF]}'.`); }
    N.fire(this, 'readystatechange');
    const n = this.#body().length;
    this.#progress(this, 'load', n, n); this.#progress(this, 'loadend', n, n);
  }
  #finish() { clearTimeout(this.#timer); this.#stop = null; this.#sent = false; }
  #end(kind) {
    this.#stop?.(); this.#finish(); this.#r = null; this.#clear();
    ++this.#run;
    this.#to(4);
    const run = this.#run, uploading = this.#uploading && this.#heard;
    this.#uploading = false;
    if (uploading) { this.#progress(this.#upload, kind); this.#progress(this.#upload, 'loadend'); }
    this.#progress(this, kind);
    if (run === this.#run) this.#progress(this, 'loadend');
  }
  abort() {
    this.#stop?.();
    if (this.#state === 1 && this.#sent || this.#state === 2 || this.#state === 3) this.#end('abort');
    if (this.#state === 4) { this.#state = 0; this.#r = null; this.#clear(); }
  }
  getResponseHeader(name) { need(arguments, 1, 'getResponseHeader', 'XMLHttpRequest'); name = byteText(name).toLowerCase(); const l = (this.#r?.headers ?? []).filter((h) => h[0] === name); return l.length ? l.map((h) => h[1]).join(', ') : null; }
  getAllResponseHeaders() {
    if (!this.#r) return '';
    const names = [...new Set(this.#r.headers.map((h) => h[0]))].sort((a, b) => a.toUpperCase() < b.toUpperCase() ? -1 : 1);
    return names.map((n) => `${n}: ${this.getResponseHeader(n)}\r\n`).join('');
  }
  /** The type that the response has, or that the page says it has. */
  #mimeType() { return parseMime(this.#mime ?? this.getResponseHeader('content-type') ?? '') ?? { essence: 'text/xml', params: new Map() }; }
  /** The same with the encoding that counts. */
  #contentType(own = this.#type === 'document') {
    const m = this.#mimeType(), sent = parseMime(this.getResponseHeader('content-type') ?? '');
    let charset = m.params.get('charset') ?? sent?.params.get('charset');
    if (!charset && (own || this.#type === '') && this.#r) {
      const head = N.latin1(this.#body().subarray(0, 1024));
      if (/[/+]xml$/.test(m.essence)) charset = /^<\?xml[^>]*\bencoding=["']([\w.:-]+)/.exec(head)?.[1];
      else if (own && m.essence === 'text/html') charset = /<meta[^>]*\bcharset=["']?([\w.:-]+)/i.exec(head)?.[1];
    }
    return charset ? `${m.essence};charset=${charset}` : m.essence;
  }
  get responseText() {
    if (this.#type !== '' && this.#type !== 'text') throw error('InvalidStateError', `Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '${this.#type}').`);
    return this.#state >= 3 && this.#r ? N.decodeText(this.#body(), this.#contentType()) : '';
  }
  get responseXML() {
    if (this.#type !== '' && this.#type !== 'document') throw error('InvalidStateError', `Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '${this.#type}').`);
    return this.#document(this.#type === 'document');
  }
  #document(html) {
    if (this.#state !== 4 || !this.#r) return null;
    if (this.#cached !== undefined) return this.#cached;
    const type = this.#contentType(true).toLowerCase(), text = N.decodeText(this.#body(), type);
    let d = null;
    if (type.startsWith('text/html')) d = html ? N.parseHTML(text) : null;
    else if (!type || /[/+]xml/.test(type)) { d = N.parseXML(text, type.split(';')[0].trim() || 'text/xml'); if (typeof d === 'string') d = null; }
    if (d) N.documentUrl(d, this.responseURL);
    return this.#cached = d;
  }
  get response() {
    if (this.#type === '' || this.#type === 'text') return this.responseText;
    if (this.#state !== 4 || !this.#r) return null;
    if (this.#type === 'document') return this.#document(true);
    if (this.#cached === undefined) switch (this.#type) {
      case 'arraybuffer': this.#cached = this.#body().slice().buffer; break;
      case 'blob': this.#cached = new Blob(SECRET, { bytes: this.#body(), type: writeMime(this.#mimeType()) }); break;
      case 'json': try { this.#cached = JSON.parse(decodeUtf8(this.#body())); } catch { this.#cached = null; }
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
    this.#stop = load({ initiator: 'other', parts: N.url(this.#url), method: 'GET', headers, body: null, credentials: this.#credentials ? 'include' : 'same-origin', cache: 'no-store', live: true, trusted: true }, (err, r) => {
      if (this.#state === 2) return;
      if (err || r.status !== 200 || !r.headers.some((h) => h[0] === 'content-type' && h[1].startsWith('text/event-stream'))) { const again = err && err !== 'refused' && /^(https?|data|blob):$/.test(N.url(this.#url)[PROTOCOL]); this.#state = again ? 0 : 2; N.fire(this, 'error'); if (again && this.#state === 0) this.#again(); return; }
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

/** Where a WebSocket is to connect to. Checks the protocols as well. */
const socketAddress = (url, list, how) => {
  const p = N.url(url, N.baseUrl());
  if (!p) throw error('SyntaxError', `${how}: The URL '${url}' is invalid.`);
  const u = new URL(p[HREF]);
  if (u.protocol === 'http:') u.protocol = 'ws:'; else if (u.protocol === 'https:') u.protocol = 'wss:';
  if (u.protocol !== 'ws:' && u.protocol !== 'wss:') throw error('SyntaxError', `${how}: The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '${u.protocol.slice(0, -1)}' is not allowed.`);
  if (u.href.includes('#')) throw error('SyntaxError', `${how}: The URL contains a fragment identifier ('${u.hash.slice(1)}'). Fragment identifiers are not allowed in WebSocket URLs.`);
  for (const x of list) if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(x)) throw error('SyntaxError', `${how}: The subprotocol '${x}' is invalid.`);
  if (new Set(list).size !== list.length) throw error('SyntaxError', `${how}: The subprotocol list contains duplicates.`);
  return u;
};
const liveSockets = new Set(); // Connections stay while something can still come from them.
class WebSocket extends EventTarget {
  #url; #id; #origin; #state = 0; #type = 'blob'; #protocol = ''; #unsent = 0;
  constructor(url, protocols = []) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
    super();
    url = usv(url);
    const list = protocols !== null && typeof protocols === 'object' && callable(protocols[Symbol.iterator]) ? [...protocols].map((p) => `${p}`) : [`${protocols}`];
    const u = socketAddress(url, list, "Failed to construct 'WebSocket'");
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
