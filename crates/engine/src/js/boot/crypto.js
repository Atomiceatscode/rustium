(function (N, global, T) {
'use strict';
// Cryptography. This part only runs once a page uses it. `T` has what
// the other parts share.
const { ArrayBuffer, DataView, JSON, Map, Math, Object, Promise, Reflect, SECRET, Set, TextDecoder, TypeError, Uint8Array, copies, error, expose, has, mail, need, secret, sequence, uuid, viewName } = T;
// ---- cryptography --------------------------------------------------------

// The rules of https://w3c.github.io/webcrypto/ and of the drafts on secure
// curves and modern algorithms next to it. The numbers are crunched by
// `N.crypto` in crypto.rs.
{
  const fail = (name, message) => { throw error(name, message); };
  const refuse = (message) => { throw new TypeError(message); };

  // ---- calls of the natives ----

  /** Work that waits for one of the background threads. */
  const jobs = new Map();
  let port = 0, job = 0;
  const SLOW = new Set(['rsaGenerate', 'rsaSign', 'rsaOaep', 'pbkdf2', 'argon2']);
  const WHY = { OperationError: 'The operation failed for an operation-specific reason', DataError: 'The key data is malformed or does not fit the algorithm' };
  const settle = ([name, ...values]) => name === null ? values : fail(name, WHY[name] ?? 'The operation is not supported');
  /** The results of a function, at once. */
  const all = (name, ...args) => settle(N.crypto(0, 0, name, args));
  const now = (name, ...args) => all(name, ...args)[0];
  /** The results, or a promise for them if the work is long. */
  const later = (name, ...args) => {
    if (!SLOW.has(name) && args.reduce((n, a) => n + (a?.byteLength ?? 0), 0) < 65536) return all(name, ...args);
    if (!port) {
      const [a, b] = N.ports();
      mail.set(a, (list) => { if (list) { const [id, ...r] = list, f = jobs.get(id); jobs.delete(id); f?.(r); } });
      N.portOpen(a);
      port = b;
    }
    return new Promise((resolve, reject) => {
      jobs.set(++job, (r) => { try { resolve(settle(r)); } catch (e) { reject(e); } });
      N.crypto(port, job, name, args);
    });
  };
  const one = async (name, ...args) => (await later(name, ...args))[0];

  // ---- bytes ----

  const bufferOf = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), 'buffer').get;
  const dataBufferOf = Object.getOwnPropertyDescriptor(DataView.prototype, 'buffer').get;
  const sizeOf = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
  const canGrow = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'resizable')?.get;
  /** Whether a value is a BufferSource. Shared and resizable buffers are not allowed. */
  const isBytes = (v) => {
    const kind = N.kind(v);
    if (kind !== 'buffer' && kind !== 'view') return false;
    try {
      const b = kind === 'buffer' ? v : Reflect.apply(Reflect.apply(viewName, v, []) ? bufferOf : dataBufferOf, v, []);
      Reflect.apply(sizeOf, b, []); // Throws for shared ones.
      return !canGrow || !Reflect.apply(canGrow, b, []);
    } catch { return false; }
  };
  const bytesOf = (v, what = 'data') => isBytes(v) ? v : refuse(`The provided value for '${what}' is not of type '(ArrayBuffer or ArrayBufferView)'.`);
  const copy = N.copyBytes;
  const join = (...parts) => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.byteLength, 0));
    let at = 0;
    for (const p of parts) { out.set(new Uint8Array(p), at); at += p.byteLength; }
    return out.buffer;
  };
  const same = (a, b) => now('equal', a, b);
  const to64 = (b) => N.base64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  const from64 = (s, what) => {
    if (s === undefined) fail('DataError', `The JWK member "${what}" is missing`);
    const t = /^[\w-]*$/.test(s) ? N.atob(s.replace(/-/g, '+').replace(/_/g, '/')) : null;
    if (t === null) fail('DataError', `The JWK member "${what}" could not be base64url decoded`);
    const b = new Uint8Array(t.length);
    for (let i = 0; i < b.length; i++) b[i] = t.charCodeAt(i);
    return b.buffer;
  };

  // ---- arguments ----

  const FORMATS = ['raw', 'raw-public', 'raw-private', 'raw-seed', 'raw-secret', 'spki', 'pkcs8', 'jwk'];
  const USAGES = ['encrypt', 'decrypt', 'sign', 'verify', 'deriveKey', 'deriveBits', 'wrapKey', 'unwrapKey', 'encapsulateKey', 'encapsulateBits', 'decapsulateKey', 'decapsulateBits'];
  const pick = (list, v, type) => { v = `${v}`; return list.includes(v) ? v : refuse(`The provided value '${v}' is not a valid enum value of type ${type}.`); };
  const formatOf = (v) => pick(FORMATS, v, 'KeyFormat');
  const usagesOf = (v) => { const l = sequence(v).map((u) => pick(USAGES, u, 'KeyUsage')); return USAGES.filter((u) => l.includes(u)); };
  const keyOf = (v) => isKey(v) ? v : refuse("The provided value is not of type 'CryptoKey'.");
  const whole = (max) => (v, what) => {
    const n = Math.trunc(+v);
    return n >= 0 && n <= max ? n + 0 : refuse(`Failed to read the '${what}' property: Value is outside the range of an integer type.`);
  };
  /** The bits of the digests, and of the blocks that they work on. */
  const HASHES = { 'SHA-1': [160, 512], 'SHA-256': [256, 512], 'SHA-384': [384, 1024], 'SHA-512': [512, 1024], 'SHA3-256': [256, 1088], 'SHA3-384': [384, 832], 'SHA3-512': [512, 576] };
  /** Converts the members of algorithm dictionaries. */
  const TYPES = {
    octet: whole(255), short: whole(65535), long: whole(0xffffffff),
    buffer: (v, what) => copy(bytesOf(v, what)),
    number: (v, what) => N.kind(v) === 'view' && Reflect.apply(viewName, v, []) === 'Uint8Array' ? copy(bytesOf(v, what)) : refuse(`The '${what}' property is not of type 'Uint8Array'.`),
    hash: (v) => normalize('digest', v).name,
    text: (v) => `${v}`,
    key: keyOf,
  };

  /** All algorithms by their names in capitals. Each has `ops`: for every
   * operation the members of its dictionary, in the order they are read, those
   * with a question mark optional. */
  const ALGORITHMS = new Map();
  const capitals = (s) => s.replace(/[a-z]/g, (c) => c.toUpperCase());
  const add = (name, a) => ALGORITHMS.set(capitals(name), { name, ...a });
  const dictionary = (s) => (s ? s.split(' ') : []).map((m) => { const [, name, optional, type] = /^(\w+)(\??):(\w+)$/.exec(m); return { name, optional: !!optional, type: TYPES[type] }; });
  /** "Normalize an algorithm": checks that it can do something and reads the
   * parameters for that. */
  function normalize(op, a) {
    if (a === null || typeof a !== 'object' && typeof a !== 'function') a = { __proto__: null, name: `${a}` };
    const given = a.name;
    if (given === undefined) refuse('Algorithm: name: Missing or not a string');
    const found = ALGORITHMS.get(capitals(`${given}`));
    if (!found || !has(found.ops, op)) fail('NotSupportedError', `Algorithm: Unrecognized name or not supported for ${op}`);
    const p = { __proto__: null, name: found.name, of: found };
    let members = found.ops[op];
    if (typeof members === 'string') members = found.ops[op] = dictionary(members);
    for (const { name, optional, type } of members) {
      const v = a[name];
      if (v !== undefined) p[name] = type(v, name);
      else if (!optional) refuse(`${found.name}: ${name}: Missing required property`);
    }
    if (p.hash !== undefined && !has(HASHES, p.hash)) fail('NotSupportedError', 'The hash function is not supported here');
    return p;
  }

  // ---- keys ----

  // What is known of a key: type, extractable, name, usages, bytes, and for
  // some hash, length, curve, exponent. The bytes never change.
  let stateOf, isKey;
  class CryptoKey {
    #k; #algorithm; #usages;
    static { stateOf = (k) => k.#k; isKey = (v) => typeof v === 'object' && v !== null && #k in v; }
    constructor(key = null, k = null) { secret(key); this.#k = k; }
    get type() { return this.#k.type; }
    get extractable() { return this.#k.extractable; }
    get algorithm() { return this.#algorithm ??= algorithmOf(this.#k); }
    get usages() { return this.#usages ??= [...this.#k.usages]; }
  }
  function algorithmOf(k) {
    const o = { name: k.name };
    if (k.exponent) { o.modulusLength = k.length; o.publicExponent = new Uint8Array(copy(k.exponent)); }
    else if (k.length !== undefined) o.length = k.length;
    if (k.hash) o.hash = { name: k.hash };
    if (k.curve) o.namedCurve = k.curve;
    return o;
  }
  const FIELDS = ['type', 'extractable', 'name', 'bytes', 'hash', 'length', 'curve', 'exponent'];
  copies('CryptoKey', (v) => isKey(v), (v, put) => { const k = stateOf(v); put.raw(k.usages.join()); for (const f of FIELDS) put.raw(k[f]); },
    (get) => { const u = get.raw(), k = { usages: u ? u.split(',') : [] }; for (const f of FIELDS) k[f] = get.raw(); return new CryptoKey(SECRET, k); });
  const newKey = (k) => new CryptoKey(SECRET, k);
  const about = (k) => ALGORITHMS.get(capitals(k.name));

  const only = (usages, allowed) => { if (usages.some((u) => !allowed.includes(u))) fail('SyntaxError', 'Cannot create a key using the specified key usages.'); };
  const some = (usages) => { if (!usages.length) fail('SyntaxError', 'Usages cannot be empty when creating a key.'); };
  const wants = (k, type) => { if (k.type !== type) fail('InvalidAccessError', `The key is not a ${type} key`); };
  const badFormat = () => fail('NotSupportedError', 'Unsupported key format for this algorithm');

  // ---- JSON Web Keys ----

  const JWK = ['alg', 'crv', 'd', 'dp', 'dq', 'e', 'ext', 'k', 'key_ops', 'kty', 'n', 'oth', 'p', 'priv', 'pub', 'q', 'qi', 'use', 'x', 'y'];
  /** Converts to the dictionary JsonWebKey. */
  function jwkOf(v) {
    const o = { __proto__: null };
    if (v === undefined || v === null) return o;
    if (typeof v !== 'object' && typeof v !== 'function') refuse("The provided value is not of type 'JsonWebKey'.");
    for (const m of JWK) {
      const x = v[m];
      if (x !== undefined) o[m] = m === 'ext' ? !!x : m === 'key_ops' ? sequence(x).map((s) => `${s}`) : m === 'oth' ? sequence(x) : `${x}`;
    }
    return o;
  }
  /** The checks that all kinds have in common. `alg` lists what is allowed. */
  function checkJwk(j, kty, use, alg, extractable, usages) {
    const bad = (m) => fail('DataError', `The JWK "${m}" member was inconsistent with that specified by the Web Crypto call`);
    if (j.kty !== kty) bad('kty');
    if (usages.length && j.use !== undefined && j.use !== use) bad('use');
    if (j.key_ops && (new Set(j.key_ops).size !== j.key_ops.length || usages.some((u) => !j.key_ops.includes(u)))) bad('key_ops');
    if (j.ext === false && extractable) bad('ext');
    if (alg && j.alg !== undefined && !alg.includes(j.alg)) bad('alg');
  }

  // ---- symmetric keys ----

  const fullBytes = (n) => { if (n % 8) fail('OperationError', 'The length must be a multiple of 8 bits'); };
  /** Clears what is behind the last bit. */
  const trim = (b, bits) => { if (bits % 8) b[b.length - 1] &= 0xff << 8 - bits % 8; };
  /** An algorithm whose keys are bytes. `length(p)` gives the bits of a new
   * key, `fit(k, p)` checks an imported one, `old` allows the format "raw". */
  function symmetric(name, { ops, usages, use, params = '', importing = '', length, fit, jwkName, old = false, ...rest }) {
    add(name, {
      ops: { generateKey: params, importKey: importing, exportKey: '', length: params, ...ops },
      keyLength: length, private: usages, ...rest,
      generate(p, extractable, wanted) {
        only(wanted, usages);
        const bits = length(p), b = new Uint8Array(Math.ceil(bits / 8));
        some(wanted);
        for (let i = 0; i < b.length; i += 65536) N.random(b.subarray(i, i + 65536));
        trim(b, bits);
        return newKey({ type: 'secret', extractable, name, usages: wanted, bytes: b.buffer, hash: p.hash, length: params ? bits : undefined });
      },
      import(how, data, p, extractable, wanted) {
        only(wanted, usages);
        rest.check?.importKey?.(p);
        const k = { type: 'secret', extractable, name, usages: wanted, hash: p.hash };
        if (how === 'jwk') {
          checkJwk(data, 'oct', use, null, extractable, wanted);
          k.bytes = from64(data.k, 'k');
        } else if (how === 'raw-secret' || how === 'raw' && old) k.bytes = data;
        else badFormat();
        fit(k, p);
        if (how === 'jwk') { const alg = jwkName(k); if (alg && data.alg !== undefined && data.alg !== alg) fail('DataError', 'The JWK member "alg" does not fit the key'); }
        return k;
      },
      export(how, k) {
        if (how === 'jwk') { const alg = jwkName(k); return { ...alg && { alg }, k: to64(k.bytes), kty: 'oct' }; }
        return how === 'raw-secret' || how === 'raw' && old ? copy(k.bytes) : badFormat();
      },
    });
  }
  const CIPHER_USAGES = ['encrypt', 'decrypt', 'wrapKey', 'unwrapKey'];
  const aesLength = ({ length }) => [128, 192, 256].includes(length) ? length : fail('OperationError', 'AES key length must be 128, 192, or 256 bits');
  function aes(name, ops, { check, cipher, usages = CIPHER_USAGES, old = true, short = name.slice(4) }) {
    symmetric(name, {
      ops, usages, use: 'enc', params: 'length:short', old, length: aesLength, cipher, check: { encrypt: check, decrypt: check, generateKey: aesLength },
      fit(k) { k.length = k.bytes.byteLength * 8; if (![128, 192, 256].includes(k.length)) fail('DataError', 'AES key data must be 128, 192 or 256 bits'); },
      jwkName: (k) => `A${k.length}${short}`,
    });
  }
  const both = (params) => ({ encrypt: params, decrypt: params });
  const AEAD = both('additionalData?:buffer iv:buffer tagLength?:octet');
  const sizeIs = (b, n, what) => { if (b.byteLength !== n) fail('OperationError', `${what} must be ${n} bytes`); };
  const tagIn = (p, list) => { if (!list.includes(p.tagLength ?? 128)) fail('OperationError', 'The tag length is invalid'); };
  aes('AES-CBC', both('iv:buffer'), { check: (p) => sizeIs(p.iv, 16, 'AES-CBC IV'), cipher: (on, p, k, data) => one('aesCbc', on, k.bytes, p.iv, data) });
  aes('AES-CTR', both('counter:buffer length:octet'), {
    check(p) { sizeIs(p.counter, 16, 'AES-CTR counter'); if (p.length < 1 || p.length > 128) fail('OperationError', 'AES-CTR length must be from 1 to 128'); },
    cipher: (on, p, k, data) => one('aesCtr', k.bytes, p.counter, p.length, data),
  });
  aes('AES-GCM', AEAD, { check: (p) => tagIn(p, [32, 64, 96, 104, 112, 120, 128]), cipher: (on, p, k, data) => one('aesGcm', on, k.bytes, p.iv, data, p.additionalData, (p.tagLength ?? 128) / 8) });
  aes('AES-OCB', AEAD, {
    old: false,
    check(p) { tagIn(p, [64, 96, 128]); if (!p.iv.byteLength || p.iv.byteLength > 15) fail('OperationError', 'AES-OCB IV must be from 1 to 15 bytes'); },
    cipher: (on, p, k, data) => one('aesOcb', on, k.bytes, p.iv, data, p.additionalData, (p.tagLength ?? 128) / 8),
  });
  aes('AES-KW', { wrapKey: '', unwrapKey: '' }, { usages: ['wrapKey', 'unwrapKey'], cipher: (on, p, k, data) => one('aesKw', on, k.bytes, data) });
  {
    const check = (p) => { sizeIs(p.iv, 12, 'ChaCha20-Poly1305 IV'); tagIn(p, [128]); };
    symmetric('ChaCha20-Poly1305', {
      ops: AEAD, usages: CIPHER_USAGES, use: 'enc', length: () => 256, check: { encrypt: check, decrypt: check },
      fit(k) { if (k.bytes.byteLength !== 32) fail('DataError', 'The key must be 256 bits'); },
      jwkName: () => 'C20P', cipher: (on, p, k, data) => one('chacha', on, k.bytes, p.iv, data, p.additionalData),
    });
  }

  /** The length that import parameters ask for has to end in the last byte. */
  const fitLength = (k, p) => {
    const bits = k.bytes.byteLength * 8, { length = bits } = p;
    if (!bits || length > bits || length <= bits - 8) fail('DataError', 'The key length does not fit the key data');
    if (length % 8) { const b = new Uint8Array(copy(k.bytes)); trim(b, length); k.bytes = b.buffer; }
    k.length = length;
  };
  const noZero = (p) => { if (p.length === 0) fail('DataError', 'The key length must not be zero'); };
  const macLength = (standard) => (p) => (p.length ?? standard(p)) || fail('OperationError', 'The key length must not be zero');
  const HMAC = 'hash:hash length?:long';
  symmetric('HMAC', {
    ops: { sign: '', verify: '' }, usages: ['sign', 'verify'], use: 'sig', params: HMAC, importing: HMAC, old: true,
    length: macLength((p) => HASHES[p.hash][1]), check: { generateKey: macLength(() => 1), importKey: noZero }, fit: fitLength,
    jwkName: (k) => k.hash.startsWith('SHA-') ? `HS${k.hash.slice(4)}` : undefined, sign: (p, k, data) => one('hmac', k.hash, k.bytes, data),
  });
  for (const bits of [128, 256]) {
    const params = 'customization?:buffer outputLength:long', check = (p) => fullBytes(p.outputLength);
    symmetric(`KMAC${bits}`, {
      ops: { sign: params, verify: params }, usages: ['sign', 'verify'], use: 'sig', params: 'length?:long', importing: 'length?:long',
      length: macLength(() => bits), check: { generateKey: macLength(() => 1), importKey: noZero, sign: check, verify: check }, fit: fitLength,
      jwkName: () => `K${bits}`, sign: (p, k, data) => one('kmac', bits, k.bytes, p.customization, data, p.outputLength / 8),
    });
  }

  // ---- derivation from bytes ----

  function derivation(name, params, { old = true, check, derive }) {
    const usable = ['deriveKey', 'deriveBits'];
    add(name, {
      ops: { importKey: '', deriveBits: params, length: '' }, keyLength: () => null, private: usable, check: { deriveBits: check },
      import(how, data, p, extractable, usages) {
        if (how !== 'raw-secret' && !(how === 'raw' && old)) badFormat();
        only(usages, usable);
        if (extractable) fail('SyntaxError', `${name} keys cannot be extractable`);
        return { type: 'secret', extractable, name, usages, bytes: data };
      },
      derive: (p, k, length) => length ? derive(p, k, length / 8) : new ArrayBuffer(0),
    });
  }
  const wantLength = (n) => { if (n === null) fail('OperationError', 'The length must not be null'); fullBytes(n); };
  derivation('HKDF', 'hash:hash info:buffer salt:buffer', {
    check(p, n) { wantLength(n); if (n > 255 * HASHES[p.hash][0]) fail('OperationError', 'The length is too large for HKDF'); },
    derive: (p, k, n) => one('hkdf', p.hash, k.bytes, p.salt, p.info, n),
  });
  derivation('PBKDF2', 'hash:hash iterations:long salt:buffer', {
    check(p, n) { wantLength(n); if (!p.iterations) fail('OperationError', 'PBKDF2 needs at least one iteration'); },
    derive: (p, k, n) => one('pbkdf2', p.hash, k.bytes, p.salt, p.iterations, n),
  });
  ['Argon2d', 'Argon2i', 'Argon2id'].forEach((name, kind) => derivation(name, 'associatedData?:buffer memory:long nonce:buffer parallelism:long passes:long secretValue?:buffer version?:octet', {
    old: false,
    check(p, n) {
      wantLength(n);
      if (n < 32 || (p.version ?? 0x13) !== 0x13 || !p.parallelism || p.parallelism > 0xffffff || p.memory < 8 * p.parallelism || !p.passes || p.nonce.byteLength < 8)
        fail('OperationError', 'The parameters of Argon2 are invalid');
    },
    derive: (p, k, n) => one('argon2', kind, k.bytes, p.nonce, p.secretValue, p.associatedData, p.parallelism, p.memory, p.passes, n),
  }));

  // ---- hashes ----

  for (const name in HASHES) add(name, { ops: { digest: '' }, digest: (p, data) => one('digest', name, data) });
  const free = (name, params) => add(name, {
    ops: { digest: params },
    check: { digest(p) { fullBytes(p.outputLength); const d = p.domainSeparation; if (d !== undefined && (d < 1 || d > 0x7f)) fail('OperationError', 'The domain separation byte is invalid'); } },
    digest: (p, data) => one('freeDigest', name, data, p.outputLength / 8, p.functionName, p.customization, p.domainSeparation ?? 0x1f),
  });
  for (const bits of [128, 256]) {
    free(`cSHAKE${bits}`, 'customization?:buffer functionName?:buffer outputLength:long');
    free(`TurboSHAKE${bits}`, 'domainSeparation?:octet outputLength:long');
    free(`KT${bits}`, 'customization?:buffer outputLength:long');
  }

  // ---- pairs of keys ----

  /** Both keys of a new pair, from what they share and the bytes of each. */
  const newPair = (k, usages, open, own, extractable, publicBytes, bytes) => ({
    publicKey: newKey({ ...k, type: 'public', extractable: true, usages: usages.filter((u) => open.includes(u)), bytes: publicBytes }),
    privateKey: newKey({ ...k, type: 'private', extractable, usages: own, bytes }),
  });

  const RSA_JWK = ['n', 'e', 'd', 'p', 'q', 'dp', 'dq', 'qi'];
  function rsa(name, { ops, open, closed, use, jwkName, methods }) {
    const check = (p) => {
      const e = new Uint8Array(p.publicExponent), first = e.findIndex((b) => b), size = first < 0 ? 0 : e.length - first;
      if (p.modulusLength < 512 || p.modulusLength > 16384 || p.modulusLength % 8 || !size || size > 8 || !(e.at(-1) & 1) || size === 1 && e.at(-1) < 3) fail('OperationError', 'The parameters for the RSA key are not supported');
    };
    add(name, {
      ops: { generateKey: 'modulusLength:long publicExponent:number hash:hash', importKey: 'hash:hash', exportKey: '', getPublicKey: '', ...ops },
      private: closed, public: open, check: { generateKey: check }, ...methods,
      async generate(p, extractable, usages) {
        only(usages, [...open, ...closed]);
        check(p);
        const own = usages.filter((u) => closed.includes(u));
        some(own);
        const [d, n] = await later('rsaGenerate', p.modulusLength, p.publicExponent);
        return newPair({ name, hash: p.hash, length: p.modulusLength, exponent: p.publicExponent }, usages, open, own, extractable, n, d);
      },
      import(how, data, p, extractable, usages) {
        const type = how === 'pkcs8' || how === 'jwk' && data.d !== undefined ? 'private' : 'public', k = { type, extractable, name, usages, hash: p.hash };
        if (!['spki', 'pkcs8', 'jwk'].includes(how)) badFormat();
        only(usages, type === 'private' ? closed : open);
        if (how !== 'jwk') k.bytes = now(how === 'spki' ? 'fromSpki' : 'fromPkcs8', 'RSA', data);
        else {
          const alg = jwkName(p.hash);
          checkJwk(data, 'RSA', use, alg && [alg], extractable, usages);
          if (data.oth) fail('NotSupportedError', 'RSA keys with more than two primes are not supported');
          k.bytes = now('rsaFrom', ...RSA_JWK.slice(0, type === 'private' ? 8 : 2).map((m) => from64(data[m], m)));
        }
        const [n, e] = all('rsaParts', type === 'private', k.bytes);
        k.length = n.byteLength * 8 + 24 - Math.clz32(new Uint8Array(n)[0]);
        k.exponent = e;
        return k;
      },
      export(how, k) {
        if (how === 'jwk') {
          const alg = jwkName(k.hash), j = { ...alg && { alg }, kty: 'RSA' };
          all('rsaParts', k.type === 'private', k.bytes).forEach((b, i) => { j[RSA_JWK[i]] = to64(b); });
          return j;
        }
        if (how !== 'spki' && how !== 'pkcs8') badFormat();
        wants(k, how === 'spki' ? 'public' : 'private');
        return now(how === 'spki' ? 'toSpki' : 'toPkcs8', 'RSA', k.bytes);
      },
      publicBytes: (k) => now('rsaPublic', k.bytes),
    });
  }
  const shaNumber = (hash) => hash.startsWith('SHA-') ? hash.slice(4) : null;
  const rsaSigning = (name, params, salt, letters) => rsa(name, {
    ops: { sign: params, verify: params }, open: ['verify'], closed: ['sign'], use: 'sig', jwkName: (h) => shaNumber(h) ? letters + shaNumber(h) : undefined,
    methods: {
      sign(p, k, data) { wants(k, 'private'); return one('rsaSign', k.hash, k.bytes, salt(p), data); },
      verify(p, k, signature, data) { wants(k, 'public'); return one('rsaVerify', k.hash, k.bytes, salt(p), signature, data); },
    },
  });
  rsaSigning('RSASSA-PKCS1-v1_5', '', () => null, 'RS');
  rsaSigning('RSA-PSS', 'saltLength:long', (p) => p.saltLength, 'PS');
  rsa('RSA-OAEP', {
    ops: both('label?:buffer'), open: ['encrypt', 'wrapKey'], closed: ['decrypt', 'unwrapKey'], use: 'enc',
    jwkName: (h) => h === 'SHA-1' ? 'RSA-OAEP' : shaNumber(h) ? `RSA-OAEP-${shaNumber(h)}` : undefined,
    methods: { cipher(on, p, k, data) { wants(k, on ? 'public' : 'private'); return one('rsaOaep', on, k.hash, k.bytes, p.label, data); } },
  });

  const CURVES = { 'P-256': 32, 'P-384': 48, 'P-521': 66 };
  /** The native name for a kind of key, and how long its secrets are. */
  const kindOf = (k) => k.curve ?? k.name;
  const secretSize = (kind) => CURVES[kind] ?? { Ed448: 57, X448: 56 }[kind] ?? (kind.startsWith('ML-KEM') ? 64 : 32);
  const publicOf = (k) => k.type === 'public' ? k.bytes : k.bytes.slice(secretSize(kindOf(k)));
  /** An algorithm on a curve or lattice. `kty` tells the family of JWK; with
   * `seed` secrets are seeds, and without `der` there are no such formats. */
  function pair(name, { ops, kty, open, closed, use, alg, seed = false, der = true, check, methods }) {
    const curve = kty === 'EC', params = curve ? 'namedCurve:text' : '', hidden = kty === 'AKP' ? 'priv' : 'd';
    const known = (error) => (p) => { if (curve && !has(CURVES, p.namedCurve)) fail(error, 'The curve is not supported'); };
    const fits = (how) => how === 'jwk' || how === 'raw-public' || der && (how === 'spki' || how === 'pkcs8') || how === (seed ? 'raw-seed' : 'raw');
    add(name, {
      ops: { generateKey: params, importKey: params, exportKey: '', getPublicKey: '', ...ops },
      private: closed, public: open, ...methods, check: { ...check, generateKey: known('NotSupportedError'), importKey: known('DataError') },
      generate(p, extractable, usages) {
        only(usages, [...open, ...closed]);
        known('NotSupportedError')(p);
        const own = usages.filter((u) => closed.includes(u)), kind = p.namedCurve ?? name;
        some(own);
        const bytes = now('generate', kind);
        return newPair({ name, curve: p.namedCurve }, usages, open, own, extractable, bytes.slice(secretSize(kind)), bytes);
      },
      import(how, data, p, extractable, usages) {
        const kind = p.namedCurve ?? name, type = how === 'pkcs8' || how === 'raw-seed' || how === 'jwk' && data[hidden] !== undefined ? 'private' : 'public';
        if (!fits(how)) badFormat();
        only(usages, type === 'private' ? closed : open);
        known('DataError')(p);
        let bytes;
        if (how === 'jwk') {
          const bad = (m) => fail('DataError', `The JWK member "${m}" is invalid`);
          checkJwk(data, kty, use, alg?.(kind), extractable, usages);
          if (kty === 'AKP' ? data.alg !== name : data.crv !== kind) bad(kty === 'AKP' ? 'alg' : 'crv');
          if (curve) {
            const [x, y] = ['x', 'y'].map((m) => { const b = from64(data[m], m); return b.byteLength === CURVES[kind] ? b : bad(m); });
            bytes = join(new Uint8Array([4]), x, y);
          } else bytes = kty === 'AKP' ? from64(data.pub, 'pub') : from64(data.x, 'x');
          const shown = bytes = now('public', kind, bytes);
          if (type === 'private') {
            bytes = now('private', kind, from64(data[hidden], hidden));
            if (!same(bytes.slice(secretSize(kind)), shown)) bad(hidden);
          }
        } else if (how === 'spki') bytes = now('fromSpki', kind, data);
        else if (how === 'pkcs8') bytes = now('fromPkcs8', kind, data);
        else bytes = now(type, kind, data);
        return { type, extractable, name, usages, curve: p.namedCurve, bytes };
      },
      export(how, k) {
        const kind = kindOf(k), n = secretSize(kind);
        if (!fits(how)) badFormat();
        if (how === 'jwk') {
          const b = publicOf(k), d = k.type === 'private' ? { [hidden]: to64(k.bytes.slice(0, n)) } : null;
          if (kty === 'AKP') return { alg: name, kty, ...d, pub: to64(b) };
          const j = { ...name.startsWith('Ed') ? { alg: name } : null, crv: kind, ...d, kty };
          return curve ? { ...j, x: to64(b.slice(1, 1 + n)), y: to64(b.slice(1 + n)) } : { ...j, x: to64(b) };
        }
        wants(k, how === 'pkcs8' || how === 'raw-seed' ? 'private' : 'public');
        if (how === 'spki' || how === 'pkcs8') return now(how === 'spki' ? 'toSpki' : 'toPkcs8', kind, k.bytes);
        return how === 'raw-seed' ? k.bytes.slice(0, n) : copy(k.bytes);
      },
      publicBytes: publicOf,
    });
  }
  const signing = (name, kty, params, more) => {
    const check = (p) => { if (p.context?.byteLength > 255) fail('OperationError', 'The context must not be longer than 255 bytes'); };
    pair(name, {
      ops: { sign: params, verify: params }, kty, open: ['verify'], closed: ['sign'], use: 'sig', check: { sign: check, verify: check }, ...more,
      methods: {
        sign(p, k, data) { wants(k, 'private'); return one('sign', kindOf(k), p.hash ?? '', k.bytes, p.context, data); },
        verify(p, k, signature, data) { wants(k, 'public'); return one('verify', kindOf(k), p.hash ?? '', k.bytes, p.context, signature, data); },
      },
    });
  };
  signing('ECDSA', 'EC', 'hash:hash', { alg: (curve) => [{ 'P-256': 'ES256', 'P-384': 'ES384', 'P-521': 'ES512' }[curve]] });
  signing('Ed25519', 'OKP', '', { alg: () => ['Ed25519', 'EdDSA'] });
  signing('Ed448', 'OKP', 'context?:buffer', { alg: () => ['Ed448', 'EdDSA'] });
  for (const n of [44, 65, 87]) signing(`ML-DSA-${n}`, 'AKP', 'context?:buffer', { seed: true });
  const agreeing = (name, kty) => pair(name, {
    ops: { deriveBits: 'public:key' }, kty, open: [], closed: ['deriveKey', 'deriveBits'], use: 'enc',
    check: {
      deriveBits(p, length, k) {
        const peer = stateOf(p.public);
        if (k) wants(k, 'private');
        wants(peer, 'public');
        if (peer.name !== name || k && peer.curve !== k.curve) fail('InvalidAccessError', 'The public key is for another algorithm or curve');
        if (length > secretSize(kindOf(peer)) * 8) fail('OperationError', 'The length is too large');
      },
    },
    methods: {
      derive(p, k, length) {
        const b = now('agree', kindOf(k), k.bytes, stateOf(p.public).bytes);
        if (length === null) return b;
        const out = new Uint8Array(b.slice(0, Math.ceil(length / 8)));
        trim(out, length);
        return out.buffer;
      },
    },
  });
  agreeing('ECDH', 'EC'); agreeing('X25519', 'OKP'); agreeing('X448', 'OKP');
  for (const name of ['ML-KEM-512', 'ML-KEM-768', 'ML-KEM-1024', 'MLKEM768-P256', 'MLKEM768-X25519', 'MLKEM1024-P384']) pair(name, {
    ops: { encapsulate: '', decapsulate: '' }, kty: 'AKP', open: ['encapsulateKey', 'encapsulateBits'], closed: ['decapsulateKey', 'decapsulateBits'], use: 'enc', seed: true, der: name[2] === '-',
    methods: {
      encapsulate(p, k) { wants(k, 'public'); return all('encapsulate', name, k.bytes); },
      decapsulate(p, k, text) { wants(k, 'private'); return now('decapsulate', name, k.bytes, text); },
    },
  });

  // ---- the interface ----

  /** Checks that a key is for this algorithm and may be used so. */
  const usable = (p, k, usage) => {
    if (p.name !== k.name) fail('InvalidAccessError', 'The requested operation is not valid for the provided key');
    if (!k.usages.includes(usage)) fail('InvalidAccessError', 'key.usages does not permit this operation');
  };
  const check = (op, p, ...rest) => p.of.check?.[op]?.(p, ...rest);
  const importNow = (how, data, p, extractable, usages) => {
    const k = p.of.import(how, data, p, extractable, usages);
    if (k.type !== 'public') some(usages);
    return newKey(k);
  };
  const mayLeave = (k) => {
    if (!has(about(k).ops, 'exportKey')) fail('NotSupportedError', `${k.name} keys cannot be exported`);
    if (!k.extractable) fail('InvalidAccessError', 'key is not extractable');
  };
  const exportNow = (how, k) => {
    const r = about(k).export(how, k);
    if (how !== 'jwk') return r;
    const whole = { ...r, key_ops: [...k.usages], ext: k.extractable }, out = {};
    for (const m of JWK) if (has(whole, m)) out[m] = whole[m];
    return out;
  };
  const cipher = (on, algorithm, key, data) => {
    const op = on ? 'encrypt' : 'decrypt';
    keyOf(key); bytesOf(data);
    const p = normalize(op, algorithm), k = stateOf(key), b = copy(data);
    usable(p, k, op); check(op, p);
    return p.of.cipher(on, p, k, b);
  };
  /** Wrapping has its own algorithms, and else those that encrypt. */
  const wrapping = (own, other, a) => {
    let p;
    try { p = normalize(own, a); } catch (e) { if (e?.name !== 'NotSupportedError') throw e; }
    return p ?? normalize(other, a);
  };
  const derive = (p, k, length) => { check('deriveBits', p, length, k); return p.of.derive(p, k, length); };
  /** What `supports` can be asked for, and the operation behind it. */
  const OPERATIONS = {
    generateKey: 'generateKey', importKey: 'importKey', exportKey: 'exportKey', getPublicKey: 'getPublicKey', encrypt: 'encrypt', decrypt: 'decrypt', sign: 'sign', verify: 'verify', digest: 'digest',
    deriveBits: 'deriveBits', deriveKey: 'deriveBits', encapsulateBits: 'encapsulate', encapsulateKey: 'encapsulate', decapsulateBits: 'decapsulate', decapsulateKey: 'decapsulate', wrapKey: 'encrypt', unwrapKey: 'decrypt',
  };

  class SubtleCrypto {
    constructor(key = null) { secret(key); }
    async encrypt(algorithm, key, data) { need(arguments, 3, 'encrypt', 'SubtleCrypto'); return cipher(true, algorithm, key, data); }
    async decrypt(algorithm, key, data) { need(arguments, 3, 'decrypt', 'SubtleCrypto'); return cipher(false, algorithm, key, data); }
    async sign(algorithm, key, data) {
      need(arguments, 3, 'sign', 'SubtleCrypto');
      keyOf(key); bytesOf(data);
      const p = normalize('sign', algorithm), k = stateOf(key), b = copy(data);
      usable(p, k, 'sign'); check('sign', p);
      return p.of.sign(p, k, b);
    }
    async verify(algorithm, key, signature, data) {
      need(arguments, 4, 'verify', 'SubtleCrypto');
      keyOf(key); bytesOf(signature, 'signature'); bytesOf(data);
      const p = normalize('verify', algorithm), k = stateOf(key), s = copy(signature), b = copy(data);
      usable(p, k, 'verify'); check('verify', p);
      return p.of.verify ? p.of.verify(p, k, s, b) : same(await p.of.sign(p, k, b), s);
    }
    async digest(algorithm, data) {
      need(arguments, 2, 'digest', 'SubtleCrypto');
      bytesOf(data);
      const p = normalize('digest', algorithm), b = copy(data);
      check('digest', p);
      return p.of.digest(p, b);
    }
    async generateKey(algorithm, extractable, keyUsages) {
      need(arguments, 3, 'generateKey', 'SubtleCrypto');
      const usages = usagesOf(keyUsages), p = normalize('generateKey', algorithm);
      return p.of.generate(p, !!extractable, usages);
    }
    async deriveKey(algorithm, baseKey, derivedKeyType, extractable, keyUsages) {
      need(arguments, 5, 'deriveKey', 'SubtleCrypto');
      keyOf(baseKey);
      const usages = usagesOf(keyUsages), k = stateOf(baseKey);
      const p = normalize('deriveBits', algorithm), to = normalize('importKey', derivedKeyType), size = normalize('length', derivedKeyType);
      usable(p, k, 'deriveKey');
      return importNow('raw-secret', await derive(p, k, size.of.keyLength(size)), to, !!extractable, usages);
    }
    async deriveBits(algorithm, baseKey, length = null) {
      need(arguments, 2, 'deriveBits', 'SubtleCrypto');
      keyOf(baseKey);
      const n = length === null ? null : TYPES.long(length, 'length'), p = normalize('deriveBits', algorithm), k = stateOf(baseKey);
      usable(p, k, 'deriveBits');
      return derive(p, k, n);
    }
    async importKey(format, keyData, algorithm, extractable, keyUsages) {
      need(arguments, 5, 'importKey', 'SubtleCrypto');
      const how = formatOf(format), raw = isBytes(keyData), jwk = raw ? null : jwkOf(keyData), usages = usagesOf(keyUsages);
      const p = normalize('importKey', algorithm);
      if (raw === (how === 'jwk')) refuse(raw ? 'Key data must be an object for JWK import' : 'Key data must be a BufferSource for non-JWK formats');
      return importNow(how, raw ? copy(keyData) : jwk, p, !!extractable, usages);
    }
    async exportKey(format, key) {
      need(arguments, 2, 'exportKey', 'SubtleCrypto');
      const how = formatOf(format), k = stateOf(keyOf(key));
      mayLeave(k);
      return exportNow(how, k);
    }
    async wrapKey(format, key, wrappingKey, wrapAlgorithm) {
      need(arguments, 4, 'wrapKey', 'SubtleCrypto');
      const how = formatOf(format), k = stateOf(keyOf(key)), w = stateOf(keyOf(wrappingKey)), p = wrapping('wrapKey', 'encrypt', wrapAlgorithm);
      usable(p, w, 'wrapKey');
      mayLeave(k);
      const b = exportNow(how, k);
      check('encrypt', p);
      return p.of.cipher(true, p, w, how === 'jwk' ? N.encode(JSON.stringify(b)) : b);
    }
    async unwrapKey(format, wrappedKey, unwrappingKey, unwrapAlgorithm, unwrappedKeyAlgorithm, extractable, keyUsages) {
      need(arguments, 7, 'unwrapKey', 'SubtleCrypto');
      const how = formatOf(format), w = stateOf(keyOf(unwrappingKey));
      bytesOf(wrappedKey, 'wrappedKey');
      const usages = usagesOf(keyUsages), p = wrapping('unwrapKey', 'decrypt', unwrapAlgorithm), to = normalize('importKey', unwrappedKeyAlgorithm), data = copy(wrappedKey);
      usable(p, w, 'unwrapKey');
      check('decrypt', p);
      let b = await p.of.cipher(false, p, w, data);
      if (how === 'jwk') {
        try { b = jwkOf(JSON.parse(new TextDecoder().decode(b))); } catch { fail('DataError', 'The unwrapped data is not a JSON Web Key'); }
        if (b.kty === undefined) fail('DataError', 'The JWK member "kty" is missing');
      }
      return importNow(how, b, to, !!extractable, usages);
    }
    async encapsulateKey(encapsulationAlgorithm, encapsulationKey, sharedKeyAlgorithm, extractable, keyUsages) {
      need(arguments, 5, 'encapsulateKey', 'SubtleCrypto');
      keyOf(encapsulationKey);
      const usages = usagesOf(keyUsages), p = normalize('encapsulate', encapsulationAlgorithm), to = normalize('importKey', sharedKeyAlgorithm), k = stateOf(encapsulationKey);
      usable(p, k, 'encapsulateKey');
      const [shared, ciphertext] = p.of.encapsulate(p, k);
      return { ciphertext, sharedKey: importNow('raw-secret', shared, to, !!extractable, usages) };
    }
    async encapsulateBits(encapsulationAlgorithm, encapsulationKey) {
      need(arguments, 2, 'encapsulateBits', 'SubtleCrypto');
      keyOf(encapsulationKey);
      const p = normalize('encapsulate', encapsulationAlgorithm), k = stateOf(encapsulationKey);
      usable(p, k, 'encapsulateBits');
      const [sharedKey, ciphertext] = p.of.encapsulate(p, k);
      return { ciphertext, sharedKey };
    }
    async decapsulateKey(decapsulationAlgorithm, decapsulationKey, ciphertext, sharedKeyAlgorithm, extractable, keyUsages) {
      need(arguments, 6, 'decapsulateKey', 'SubtleCrypto');
      keyOf(decapsulationKey); bytesOf(ciphertext, 'ciphertext');
      const usages = usagesOf(keyUsages), p = normalize('decapsulate', decapsulationAlgorithm), to = normalize('importKey', sharedKeyAlgorithm), k = stateOf(decapsulationKey), text = copy(ciphertext);
      usable(p, k, 'decapsulateKey');
      return importNow('raw-secret', p.of.decapsulate(p, k, text), to, !!extractable, usages);
    }
    async decapsulateBits(decapsulationAlgorithm, decapsulationKey, ciphertext) {
      need(arguments, 3, 'decapsulateBits', 'SubtleCrypto');
      keyOf(decapsulationKey); bytesOf(ciphertext, 'ciphertext');
      const p = normalize('decapsulate', decapsulationAlgorithm), k = stateOf(decapsulationKey), text = copy(ciphertext);
      usable(p, k, 'decapsulateBits');
      return p.of.decapsulate(p, k, text);
    }
    async getPublicKey(key, keyUsages) {
      need(arguments, 2, 'getPublicKey', 'SubtleCrypto');
      const k = stateOf(keyOf(key)), usages = usagesOf(keyUsages), a = about(k);
      if (!has(a.ops, 'getPublicKey')) fail('NotSupportedError', `${k.name} has no public keys`);
      wants(k, 'private');
      only(usages, a.public);
      return newKey({ ...k, type: 'public', extractable: true, usages, bytes: a.publicBytes(k) });
    }
    static supports(operation, algorithm, additional = null) {
      need(arguments, 2, 'supports', 'SubtleCrypto');
      operation = `${operation}`;
      const second = additional !== null && ['object', 'string', 'function'].includes(typeof additional);
      let length = second || additional === null ? null : TYPES.long(additional, 'length');
      if (!has(OPERATIONS, operation)) return false;
      try {
        const op = OPERATIONS[operation], wraps = /wrapKey$/.test(operation), p = wraps ? wrapping(operation, op, algorithm) : normalize(op, algorithm);
        if (wraps && second) normalize(operation === 'wrapKey' ? 'exportKey' : 'importKey', additional);
        if (operation === 'deriveKey' || /capsulateKey$/.test(operation)) {
          const to = normalize('importKey', additional);
          check('importKey', to);
          if (operation === 'deriveKey') { const size = normalize('length', additional); length = size.of.keyLength(size); }
          else to.of.import('raw-secret', new ArrayBuffer(32), to, false, [to.of.private[0]]);
        }
        check(op, p, length);
        return true;
      } catch { return false; }
    }
  }

  class Crypto {
    #subtle = new SubtleCrypto(SECRET);
    constructor(key = null) { secret(key); }
    get subtle() { return this.#subtle; }
    getRandomValues(array) {
      need(arguments, 1, 'getRandomValues', 'Crypto');
      if (N.kind(array) !== 'view') refuse("Failed to execute 'getRandomValues' on 'Crypto': parameter 1 is not of type 'ArrayBufferView'.");
      if (!/Int|Uint/.test(Reflect.apply(viewName, array, []))) fail('TypeMismatchError', "Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView is not an integer array type.");
      if (array.byteLength > 65536) fail('QuotaExceededError', `Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length (${array.byteLength}) exceeds the number of bytes of entropy available via this API (65536).`);
      N.random(array);
      return array;
    }
    randomUUID() { return uuid(this.#subtle); }
  }
  expose('CryptoKey', CryptoKey);
  expose('SubtleCrypto', SubtleCrypto);
  expose('Crypto', Crypto);
  // Pages that came over an open line get only random numbers.
  if (!global.isSecureContext) {
    delete global.CryptoKey; delete global.SubtleCrypto;
    delete Crypto.prototype.subtle; delete Crypto.prototype.randomUUID;
  }
}
const crypto = new global.Crypto(SECRET);
return { crypto };
})
