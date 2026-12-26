// ---- CacheStorage --------------------------------------------------------

/** Requests and responses as flat lists, which can go to other worlds. */
const packRequest = (r) => {
  const s = requestState(r), h = headerList(s.headers);
  return [s.parts[HREF], s.method, s.mode, s.credentials, s.cache, s.redirect, s.referrer, s.referrerPolicy, s.integrity, s.keepalive, s.destination, h.length, ...h.flatMap(([k, v, name = k]) => [name, v]), !!s.reload, !!s.back];
};
const unpackRequest = (l, bytes = null) => {
  const [url, method, mode, credentials, cache, redirect, referrer, referrerPolicy, integrity, keepalive, destination, n] = l, headers = [];
  for (let i = 0; i < n; i++) headers.push([l[12 + 2 * i].toLowerCase(), l[13 + 2 * i], l[12 + 2 * i]]);
  return newRequest({ parts: N.url(url), method, mode, credentials, cache, redirect, referrer, referrerPolicy, integrity, keepalive, destination, headers: newHeaders(headers, 'immutable'), reload: l[12 + 2 * n], back: l[13 + 2 * n], signal: new AbortSignal(SECRET) }, bytes);
};
const packResponse = (r, bytes) => {
  const s = responseState(r), h = headerList(r.headers), i = s.inner;
  const out = [s.type, s.status, s.statusText, s.url, s.redirected, bytes && bytes.slice().buffer, h.length, ...h.flatMap(([k, v]) => [k, v])];
  if (i) out.push(i.status, i.reason, i.url, i.bytes && i.bytes.slice().buffer, i.headers.length, ...i.headers.flatMap(([k, v]) => [k, v]));
  return out;
};
/** The same as what `load` gives. */
const readResponse = (l) => {
  let at = 0;
  const next = () => l[at++], headers = () => { const h = []; for (let n = next(); n--;) h.push([next(), next()]); return h; }, buffer = (b) => b && new Uint8Array(b);
  const x = { type: next(), status: next(), reason: next(), url: next(), redirected: next(), bytes: buffer(next()), headers: headers() };
  if (at < l.length) x.inner = { status: next(), reason: next(), url: next(), bytes: buffer(next()), headers: headers() };
  return x;
};
const unpackResponse = (l) => madeOf(readResponse(l));
/** The same, if the page may have it. */
const admitted = (l) => {
  const x = readResponse(l), policy = x.type === 'opaque' && x.inner.headers.filter((h) => h[0].toLowerCase() === 'cross-origin-resource-policy').map((h) => h[1]).join(', ');
  if (policy !== false && !N.welcome(x.inner.url, policy)) throw new TypeError('The response does not allow this page to embed it.');
  return madeOf(x);
};
{
  const how = (name, what) => `Failed to execute '${name}' on '${what}': `;
  const asRequest = (r, name, what) => { try { return isA(r, 'Request') ? r : new Request(r); } catch (e) { e.message = e.message.replace(/^Failed to construct 'Request': /, how(name, what)); throw e; } };
  const plain = (url) => url.split('#')[0];
  const flat = (r) => headerList(r.headers).flatMap(([k, v]) => [k, v]);
  const options = (o, name, named = false) => {
    if (o === undefined || o === null) return { flags: 0 };
    if (typeof o !== 'object' && !callable(o)) throw new TypeError(`${name}The provided value is not of type 'CacheQueryOptions'.`);
    const cacheName = !named || o.cacheName === undefined ? undefined : `${o.cacheName}`, method = !!o.ignoreMethod;
    return { method, flags: (o.ignoreSearch ? 1 : 0) | (o.ignoreVary ? 2 : 0), cacheName };
  };
  /** Gives `null` if nothing can match. */
  const search = (id, request, o, requests, first) => {
    if (request === undefined) return N.cacheFind(id, null, null, 0, requests, first);
    if (request.method !== 'GET' && !o.method) return [];
    return N.cacheFind(id, plain(request.url), flat(request), o.flags, requests, first);
  };
  const varies = (r) => { return (r.headers.get('vary') ?? '').split(',').map((x) => x.trim().toLowerCase()).filter((x) => x); };
  const check = (q, r, name) => {
    const fail = (why) => { throw new TypeError(how(name, 'Cache') + why); }, scheme = requestState(q).parts[PROTOCOL];
    if (!/^https?:$/.test(scheme)) fail(`Request scheme '${scheme.slice(0, -1)}' is unsupported`);
    if (q.method !== 'GET') fail(`Request method '${q.method}' is unsupported`);
    if (!r) return;
    if (r.status === 206) fail('Partial response (status code 206) is unsupported');
    if (varies(r).includes('*')) fail('Vary header contains *');
  };
  const entry = (q, r, bytes) => [plain(q.url), flat(q), varies(r), packRequest(q), packResponse(r, bytes)];
  const bytesOf = async (r) => { const b = bodies.get(r); return b.bytes === null && !b.stream ? null : (await consume(r, 'put')).bytes; };
  class Cache {
    #id;
    constructor(key, id) { secret(key); this.#id = id; }
    async match(request, o = undefined) {
      need(arguments, 1, 'match', 'Cache');
      const name = how('match', 'Cache'), opts = options(o, name), [l] = search(this.#id, asRequest(request, 'match', 'Cache'), opts, false, true);
      return l && admitted(l);
    }
    async matchAll(request = undefined, o = undefined) {
      const opts = options(o, how('matchAll', 'Cache'));
      return search(this.#id, request === undefined ? undefined : asRequest(request, 'matchAll', 'Cache'), opts, false, false).map(unpackResponse);
    }
    async add(request) { need(arguments, 1, 'add', 'Cache'); return this.#addAll([request], 'add'); }
    async addAll(requests) { need(arguments, 1, 'addAll', 'Cache'); return this.#addAll(sequence(requests), 'addAll'); }
    async #addAll(list, name) {
      const all = list.map((r) => { if (isA(r, 'Request')) check(r, null, name); return r; }).map((r) => new Request(r));
      for (const r of all) check(r, null, name);
      const stop = new global.AbortController();
      try {
        const got = await Promise.all(all.map(async (q) => {
          const r = await fetchHere(q, { signal: q.signal.aborted ? q.signal : AbortSignal.any([q.signal, stop.signal]) });
          if (!r.ok) throw new TypeError(how(name, 'Cache') + 'Request failed');
          check(q, r, name);
          return [q, r, await bytesOf(r)];
        }));
        const made = got.map((g) => entry(...g));
        for (let i = 0; i < made.length; i++) for (let j = 0; j < i; j++) {
          if (made[i][0] === made[j][0] && made[j][2].every((n) => all[i].headers.get(n) === all[j].headers.get(n))) throw error('InvalidStateError', how(name, 'Cache') + 'duplicate requests');
        }
        N.cachePut(this.#id, made);
      } catch (e) { stop.abort(); throw e; }
    }
    async put(request, response) {
      need(arguments, 2, 'put', 'Cache');
      const q = asRequest(request, 'put', 'Cache');
      if (!isA(response, 'Response')) throw new TypeError(how('put', 'Cache') + "parameter 2 is not of type 'Response'.");
      check(q, response, 'put');
      if (isTaken(bodies.get(response))) throw new TypeError(how('put', 'Cache') + 'Response body is already used');
      const made = entry(q, response, null);
      made[4] = packResponse(response, await bytesOf(response));
      N.cachePut(this.#id, [made]);
    }
    async delete(request, o = undefined) {
      need(arguments, 1, 'delete', 'Cache');
      const opts = options(o, how('delete', 'Cache')), q = asRequest(request, 'delete', 'Cache');
      return (q.method === 'GET' || !!opts.method) && N.cacheRemove(this.#id, plain(q.url), flat(q), opts.flags);
    }
    async keys(request = undefined, o = undefined) {
      const opts = options(o, how('keys', 'Cache'));
      return search(this.#id, request === undefined ? undefined : asRequest(request, 'keys', 'Cache'), opts, true, false).map((l) => unpackRequest(l));
    }
  }
  const allowed = () => { if (origin() === 'null') throw error('SecurityError', 'An attempt was made to break through the security policy of the user agent.'); };
  class CacheStorage {
    #bucket;
    constructor(key = 0, bucket = 0) { secret(key); this.#bucket = bucket; }
    #in(f) { return inBucket(this.#bucket, f); }
    async match(request, o = undefined) {
      need(arguments, 1, 'match', 'CacheStorage'); allowed();
      const opts = options(o, how('match', 'CacheStorage'), true), q = asRequest(request, 'match', 'CacheStorage');
      for (const n of opts.cacheName !== undefined ? [opts.cacheName] : this.#in(() => N.cacheNames())) {
        const id = this.#in(() => N.cacheOpen(n, false)), l = id !== null && search(id, q, opts, false, true)[0];
        if (l) return admitted(l);
      }
    }
    async has(name) { need(arguments, 1, 'has', 'CacheStorage'); allowed(); name = `${name}`; return this.#in(() => N.cacheOpen(name, false)) !== null; }
    async open(name) { need(arguments, 1, 'open', 'CacheStorage'); allowed(); name = `${name}`; return new Cache(SECRET, this.#in(() => N.cacheOpen(name, true))); }
    async delete(name) { need(arguments, 1, 'delete', 'CacheStorage'); allowed(); name = `${name}`; return this.#in(() => N.cacheDelete(name)); }
    async keys() { allowed(); return this.#in(() => N.cacheNames()); }
  }
  if (global.isSecureContext) {
    const storage = new CacheStorage(SECRET);
    newCaches = (bucket) => new CacheStorage(SECRET, bucket);
    expose('Cache', Cache);
    expose('CacheStorage', CacheStorage);
    extend(global, { get caches() { return storage; } });
  }
}
