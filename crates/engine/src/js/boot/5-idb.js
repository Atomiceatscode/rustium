// ---- IndexedDB -----------------------------------------------------------

const namesOf = new WeakMap();
class DOMStringList {
  constructor(key = 0, names) { secret(key); namesOf.set(this, names); }
  get length() { return namesOf.get(this).length; }
  item(i) { need(arguments, 1, 'item', 'DOMStringList'); return namesOf.get(this)[i >>> 0] ?? null; }
  contains(name) { need(arguments, 1, 'contains', 'DOMStringList'); return namesOf.get(this).includes(`${name}`); }
}
const wrapNames = indexed(DOMStringList, (l) => namesOf.get(l));
const newNames = (names) => wrapNames(new DOMStringList(SECRET, [...names].sort((a, b) => a < b ? -1 : a > b ? 1 : 0)));
expose('DOMStringList', DOMStringList);
hide(DOMStringList.prototype, Symbol.iterator, Array.prototype.values);

// The records are kept by the engine (`idb.rs`), which also decides what may
// begin when. Here is everything that has to do with values, names and events.
// Keys go there as strings of bytes that sort like the keys themselves.
{
  // -- keys --
  const NUMBER = '\x10', DATED = '\x20', STRING = '\x30', BINARY = '\x40', LIST = '\x50', MOST = 2 ** 53;
  const eight = new DataView(new ArrayBuffer(8)), chr = String.fromCharCode;
  const fromNumber = (n) => {
    eight.setFloat64(0, n === 0 ? 0 : n);
    let a = eight.getUint32(0), b = eight.getUint32(4);
    if (a >>> 31) { a = ~a; b = ~b; } else a ^= 0x80000000;
    return chr(a >>> 24, a >>> 16 & 255, a >>> 8 & 255, a & 255, b >>> 24, b >>> 16 & 255, b >>> 8 & 255, b & 255);
  };
  const fromString = (s) => {
    let out = '';
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i);
      if (c < 0x7f) out += chr(c + 1);
      else if ((c -= 0x7f) < 0x4000) out += chr(0x80 | c >> 8, c & 255);
      else { c -= 0x4000; out += chr(0xc0, c >> 8, c & 255); }
    }
    return `${out}\0`;
  };
  const fromBytes = (bytes) => {
    let out = '';
    for (const b of bytes) out += b > 1 ? chr(b) : chr(1, b + 1);
    return `${out}\0`;
  };
  /** The bytes of a key. Null for a value that cannot be one, and undefined
   * if its type never can. */
  const toKey = (v, seen = []) => {
    switch (typeof v) {
      case 'number': return v !== v ? null : NUMBER + fromNumber(v);
      case 'string': return STRING + fromString(v);
      case 'object': if (v !== null) break; // fallthrough
      default: return undefined;
    }
    switch (N.kind(v)) {
      case 'date': { const t = N.unbox(v); return t !== t ? null : DATED + fromNumber(t); }
      case 'buffer': return v.detached ? null : BINARY + fromBytes(new Uint8Array(v));
      case 'view': return v.buffer.detached || N.outOfBounds(v) ? null : BINARY + fromBytes(new Uint8Array(v.buffer, v.byteOffset, v.byteLength));
      case 'array': {
        if (seen.includes(v)) return null;
        seen.push(v);
        let out = LIST;
        const n = v.length;
        for (let i = 0; i < n; i++) {
          const k = has(v, i) ? toKey(v[i], seen) : null;
          if (typeof k !== 'string') return null;
          out += k;
        }
        seen.pop();
        return `${out}\0`;
      }
      default: return undefined;
    }
  };
  /** The key that some bytes stand for. */
  const fromKey = (s) => {
    let i = 0;
    const byte = () => s.charCodeAt(i++);
    const number = () => {
      let a = 0, b = 0;
      for (let k = 0; k < 4; k++) a = a << 8 | byte();
      for (let k = 0; k < 4; k++) b = b << 8 | byte();
      if (a >>> 31) a ^= 0x80000000; else { a = ~a; b = ~b; }
      eight.setUint32(0, a); eight.setUint32(4, b);
      return eight.getFloat64(0);
    };
    const get = () => {
      switch (s[i++]) {
        case NUMBER: return number();
        case DATED: return new Date(number());
        case STRING: {
          let out = '';
          for (let c; (c = byte());) out += chr(c < 0x80 ? c - 1 : c < 0xc0 ? 0x7f + ((c & 63) << 8 | byte()) : 0x407f + (byte() << 8 | byte()));
          return out;
        }
        case BINARY: {
          const out = [];
          for (let c; (c = byte());) out.push(c === 1 ? byte() - 1 : c);
          return new Uint8Array(out).buffer;
        }
        default: {
          const out = [];
          while (s[i] !== '\0') plainly(out, out.length, get());
          i++;
          return out;
        }
      }
    };
    return get();
  };
  const goodKey = (v, how) => {
    const k = toKey(v);
    if (typeof k !== 'string') throw refuse('DataError', how, 'The parameter is not a valid key.');
    return k;
  };

  // -- key paths --
  const isPath = (s) => s === '' || s.split('.').every((p) => /^[\p{ID_Start}$_][\p{ID_Continue}$\u200c\u200d]*$/u.test(p));
  const NONE = Symbol('none');
  /** What a value has at a key path. */
  const evaluate = (v, path) => {
    if (Array.isArray(path)) {
      const out = [];
      for (const p of path) {
        const x = evaluate(v, p);
        if (x === NONE) return NONE;
        plainly(out, out.length, x);
      }
      return out;
    }
    if (path === '') return v;
    for (const p of path.split('.')) {
      if (typeof v === 'string' && p === 'length') { v = v.length; continue; }
      if (v === null || typeof v !== 'object') return NONE;
      if (v instanceof Blob && (p === 'size' || p === 'type' || v instanceof File && (p === 'name' || p === 'lastModified'))) v = v[p];
      else if (has(v, p)) v = v[p];
      else return NONE;
      if (v === undefined) return NONE;
    }
    return v;
  };
  /** Whether a key could be put into a value. */
  const takesKey = (v, path) => {
    const parts = path.split('.');
    parts.pop();
    const fits = (o) => o !== null && typeof o === 'object' && ['object', 'array'].includes(N.kind(o));
    for (const p of parts) {
      if (!fits(v)) return false;
      if (!has(v, p)) return true;
      v = v[p];
    }
    return fits(v);
  };
  const plainly = (o, k, value) => Object.defineProperty(o, k, { value, writable: true, enumerable: true, configurable: true });
  const inject = (v, path, key) => {
    const parts = path.split('.'), last = parts.pop();
    for (const p of parts) { if (!has(v, p)) plainly(v, p, {}); v = v[p]; }
    plainly(v, last, key);
  };
  /** The keys that a value has in an index. */
  const keysFor = (ix, value) => {
    const v = evaluate(value, ix.keyPath);
    if (v === NONE) return [];
    if (ix.multi && N.kind(v) === 'array') {
      const all = new Set();
      for (let i = 0; i < v.length; i++) { const k = has(v, i) ? toKey(v[i]) : null; if (typeof k === 'string') all.add(k); }
      return [...all];
    }
    const k = toKey(v);
    return typeof k === 'string' ? [k] : [];
  };

  // -- helpers --
  // A private name works for objects of other frames as well.
  class Inner extends (function (o) { return o; }) {
    #s;
    constructor(o, s) { super(o); this.#s = s; }
    static get(o) { return #s in o ? o.#s : undefined; }
  }
  const inner = { get: Inner.get, set: (o, s) => { new Inner(o, s); } };
  /** What is behind an object of one of the classes here. */
  const my = (o, cls) => {
    const s = o !== null && typeof o === 'object' ? inner.get(o) : undefined;
    if (!s || s.cls.name !== cls.name) throw new TypeError('Illegal invocation');
    return s;
  };
  const refuse = (name, how, why) => error(name, `Failed to execute ${how}: ${why}`);
  const whole = (v, how, most = 0xffffffff) => {
    const n = Math.trunc(Number(v));
    if (!isFinite(n) || n < 0 || n > most) throw new TypeError(`Failed to execute ${how}: Value is outside the '${most === 0xffffffff ? 'unsigned long' : 'unsigned long long'}' value range.`);
    return n;
  };
  const oneOf = (v, all, how, type) => {
    v = `${v}`;
    if (!all.includes(v)) throw new TypeError(`Failed to execute ${how}: The provided value '${v}' is not a valid enum value of type ${type}.`);
    return v;
  };
  const dictionary = (v, how, type) => {
    if (v === undefined || v === null) return {};
    if (typeof v !== 'object' && !callable(v)) throw new TypeError(`Failed to execute ${how}: The provided value is not of type '${type}'.`);
    return v;
  };
  const DIRECTIONS = ['next', 'nextunique', 'prev', 'prevunique'];

  /** Events that wait to be sent: what, along which targets, and what to do
   * then. The engine sends them, so that promises can react in between. */
  const out = [];
  let sent = null, sending = false;
  const send = (event, path, after) => { out.push({ event, path, after }); };
  register('idbNext', (threw, kept) => {
    const last = sent;
    sent = null;
    last?.after?.(threw, kept);
    sent = out.shift() ?? null;
    sending = !!sent;
    sent?.before?.();
    return sent && [sent.event, ...sent.path];
  });
  const databases = new Map(), opening = new Map(), running = new Map();

  // -- ranges --
  class IDBKeyRange {
    constructor(key = 0, s) { secret(key); inner.set(this, { cls: IDBKeyRange, ...s }); }
    get lower() { const s = my(this, IDBKeyRange); return s.lower ??= s.low === null ? undefined : fromKey(s.low); }
    get upper() { const s = my(this, IDBKeyRange); return s.upper ??= s.high === null ? undefined : fromKey(s.high); }
    get lowerOpen() { return my(this, IDBKeyRange).lowOpen; }
    get upperOpen() { return my(this, IDBKeyRange).highOpen; }
    includes(key) {
      const s = my(this, IDBKeyRange);
      need(arguments, 1, 'includes', 'IDBKeyRange');
      const k = goodKey(key, "'includes' on 'IDBKeyRange'");
      return (s.low === null || (s.lowOpen ? k > s.low : k >= s.low)) && (s.high === null || (s.highOpen ? k < s.high : k <= s.high));
    }
    static only(value) {
      need(arguments, 1, 'only', 'IDBKeyRange');
      const k = goodKey(value, "'only' on 'IDBKeyRange'");
      return newRange(k, k, false, false);
    }
    static lowerBound(lower, open = false) {
      need(arguments, 1, 'lowerBound', 'IDBKeyRange');
      return newRange(goodKey(lower, "'lowerBound' on 'IDBKeyRange'"), null, !!open, true);
    }
    static upperBound(upper, open = false) {
      need(arguments, 1, 'upperBound', 'IDBKeyRange');
      return newRange(null, goodKey(upper, "'upperBound' on 'IDBKeyRange'"), true, !!open);
    }
    static bound(lower, upper, lowerOpen = false, upperOpen = false) {
      need(arguments, 2, 'bound', 'IDBKeyRange');
      const how = "'bound' on 'IDBKeyRange'", a = goodKey(lower, how), b = goodKey(upper, how);
      if (a > b) throw refuse('DataError', how, 'The lower key is greater than the upper key.');
      if (a === b && (lowerOpen || upperOpen)) throw refuse('DataError', how, 'The lower key and upper key are equal and one of the bounds is open.');
      return newRange(a, b, !!lowerOpen, !!upperOpen);
    }
  }
  const newRange = (low, high, lowOpen, highOpen) => new IDBKeyRange(SECRET, { low, high, lowOpen, highOpen });
  expose('IDBKeyRange', IDBKeyRange);
  const ALL = { low: null, high: null, lowOpen: false, highOpen: false };
  const isRange = (v) => v !== null && typeof v === 'object' && inner.get(v)?.cls.name === 'IDBKeyRange';
  /** The range that an argument means. */
  const rangeOf = (v, how, optional) => {
    if (isRange(v)) return inner.get(v);
    if (v === undefined || v === null) {
      if (optional) return ALL;
      throw refuse('DataError', how, 'No key or key range specified.');
    }
    const k = goodKey(v, how);
    return { low: k, high: k, lowOpen: false, highOpen: false };
  };

  class IDBRecord {
    constructor(key = 0, s) { secret(key); inner.set(this, { cls: IDBRecord, ...s }); }
    get key() { return my(this, IDBRecord).key; }
    get primaryKey() { return my(this, IDBRecord).primaryKey; }
    get value() { return my(this, IDBRecord).value; }
  }
  expose('IDBRecord', IDBRecord);

  // -- requests --
  class IDBRequest extends EventTarget {
    constructor(key = 0, s) { secret(key); super(); inner.set(this, { cls: IDBRequest, done: false, result: undefined, error: null, source: null, tx: null, ...s, self: this }); }
    get result() {
      const s = my(this, IDBRequest);
      if (!s.done) throw error('InvalidStateError', "Failed to read the 'result' property from 'IDBRequest': The request has not finished.");
      return s.result;
    }
    get error() {
      const s = my(this, IDBRequest);
      if (!s.done) throw error('InvalidStateError', "Failed to read the 'error' property from 'IDBRequest': The request has not finished.");
      return s.error;
    }
    get source() { return my(this, IDBRequest).source; }
    get transaction() { return my(this, IDBRequest).tx?.self ?? null; }
    get readyState() { return my(this, IDBRequest).done ? 'done' : 'pending'; }
  }
  N.handlers(IDBRequest.prototype, ['success', 'error']);
  expose('IDBRequest', IDBRequest);
  class IDBOpenDBRequest extends IDBRequest {}
  N.handlers(IDBOpenDBRequest.prototype, ['blocked', 'upgradeneeded']);
  expose('IDBOpenDBRequest', IDBOpenDBRequest);
  class IDBVersionChangeEvent extends Event {
    #old; #new;
    constructor(type, init = undefined) {
      need(arguments, 1, 'constructor', 'IDBVersionChangeEvent');
      super(type, init);
      const o = init ?? {}, version = (v) => whole(v, "'constructor' on 'IDBVersionChangeEvent'", MOST);
      this.#new = o.newVersion === undefined || o.newVersion === null ? null : version(o.newVersion);
      this.#old = o.oldVersion === undefined ? 0 : version(o.oldVersion);
    }
    get oldVersion() { return this.#old; }
    get newVersion() { return this.#new; }
  }
  expose('IDBVersionChangeEvent', IDBVersionChangeEvent);

  const settled = (r, result, err) => { r.done = true; r.result = result; r.error = err; };

  // -- transactions --
  // A transaction is active while its events are sent and in the task that
  // made it. Its requests are done one by one, each in a task of its own.
  let fresh = [];
  register('idbSettle', () => {
    for (const t of fresh) if (t.state === 'active') t.state = 'inactive';
    fresh = [];
  });
  /** Comes back to a transaction in another task. */
  const next = (t) => {
    if (t.state === 'finished' || t.ticking || t.busy || !t.started) return;
    t.ticking = true;
    N.idbTick(t.id);
  };
  const advance = (t) => {
    while (t.state !== 'finished') {
      const op = t.queue.shift();
      if (!op) { if (t.state !== 'active') finish(t); return; }
      let result, err = null;
      try { result = op.run(); } catch (e) { err = e; }
      const r = op.request;
      if (!r) { if (err) abort(t, err); continue; }
      settled(r, result, err);
      t.busy = true;
      const after = (threw, kept) => {
        t.busy = false;
        if (t.state === 'finished') return;
        if (t.state === 'active') {
          t.state = 'inactive';
          if (threw) return abort(t, error('AbortError', 'Uncaught exception in event handler.'));
        }
        if (err && kept) return abort(t, err);
        next(t);
      };
      send(err ? new Event('error', { bubbles: true, cancelable: true }) : new Event('success'), [r.self, t.self, t.db.self], after);
      out.at(-1).before = () => { if (t.state === 'inactive') t.state = 'active'; };
      return;
    }
  };
  const over = (t) => { t.state = 'finished'; running.delete(t.id); };
  const finish = (t) => {
    over(t);
    const { db, open } = t;
    if (open) db.upgrade = null;
    if (open) N.idbSchema(t.id, pack([db.nextStore, db.nextIndex, [...db.stores.values()].map((s) =>
      [s.name, s.id, s.keyPath, s.auto, [...s.indexes.values()].map((i) => [i.name, i.id, i.keyPath, i.unique, i.multi])])]));
    N.idbEnd(t.id, true);
    send(new Event('complete'), [t.self, db.self], open && (() => {
      open.tx = null;
      if (db.closed) failOpen(open);
      else send(new Event('success'), [open.self], () => N.idbServed(open.id));
    }));
  };
  const failOpen = (open) => {
    open.tx = null;
    settled(open, undefined, error('AbortError', 'The connection was closed.'));
    send(new Event('error', { bubbles: true, cancelable: true }), [open.self], () => N.idbServed(open.id));
  };
  const abort = (t, err) => {
    if (t.state === 'finished') return;
    over(t);
    t.error = err;
    const { db, open } = t, waiting = t.queue;
    t.queue = [];
    for (const f of t.undo.reverse()) f();
    for (const { request: r } of waiting) if (r) {
      settled(r, undefined, error('AbortError', 'The transaction was aborted, so the request cannot be fulfilled.'));
      send(new Event('error', { bubbles: true, cancelable: true }), [r.self, t.self, db.self]);
    }
    send(new Event('abort', { bubbles: true }), [t.self, db.self], open && (() => failOpen(open)));
    if (open) out.at(-1).before = () => { db.upgrade = null; };
    if (!sending) N.idbTick(0);
    if (open) closeConnection(db);
    N.idbEnd(t.id, false);
  };
  const newTransaction = (s) => {
    const t = { cls: IDBTransaction, state: 'active', queue: [], undo: [], error: null, handles: new Map(), started: false, busy: false, ticking: false, open: null, ...s };
    t.self = new IDBTransaction(SECRET, t);
    running.set(t.id, t);
    return t;
  };
  /** Queues something to do. With a request, its events tell the outcome. */
  const place = (t, source, run, request = null) => {
    const r = request ?? inner.get(new IDBRequest(SECRET, { source, tx: t }));
    t.queue.push({ request: r, run });
    next(t);
    return r.self;
  };
  const later = (t, run) => { t.queue.push({ request: null, run }); next(t); };
  const active = (t, how) => {
    if (t.state !== 'active') throw refuse('TransactionInactiveError', how, t.state === 'finished' ? 'The transaction has finished.' : 'The transaction is not active.');
  };

  class IDBTransaction extends EventTarget {
    constructor(key = 0, s) { secret(key); super(); inner.set(this, s); }
    get objectStoreNames() { const t = my(this, IDBTransaction); return newNames(t.open ? t.db.stores.keys() : t.scope.keys()); }
    get mode() { return my(this, IDBTransaction).mode; }
    get durability() { return my(this, IDBTransaction).durability; }
    get db() { return my(this, IDBTransaction).db.self; }
    get error() { return my(this, IDBTransaction).error; }
    objectStore(name) {
      const t = my(this, IDBTransaction), how = "'objectStore' on 'IDBTransaction'";
      need(arguments, 1, 'objectStore', 'IDBTransaction');
      name = `${name}`;
      if (t.state === 'finished') throw refuse('InvalidStateError', how, 'The transaction has finished.');
      const info = (t.open ? t.db.stores : t.scope).get(name);
      if (!info) throw refuse('NotFoundError', how, 'The specified object store was not found.');
      return handleOf(t, info);
    }
    commit() {
      const t = my(this, IDBTransaction);
      active2(t, "'commit' on 'IDBTransaction'");
      t.state = 'committing';
      next(t);
    }
    abort() {
      const t = my(this, IDBTransaction);
      if (t.state === 'finished' || t.state === 'committing') throw refuse('InvalidStateError', "'abort' on 'IDBTransaction'", 'The transaction has finished or is committing.');
      abort(t, null);
    }
  }
  const active2 = (t, how) => { if (t.state !== 'active') throw refuse('InvalidStateError', how, 'The transaction is not active.'); };
  N.handlers(IDBTransaction.prototype, ['abort', 'complete', 'error']);
  expose('IDBTransaction', IDBTransaction);

  // -- databases --
  const newDatabase = (id, name, version, list) => {
    const [nextStore, nextIndex, stores] = list.length ? unpack(list)[0] : [1, 1, []];
    const db = { cls: IDBDatabase, id, name, version, nextStore, nextIndex, stores: new Map(), closed: false, upgrade: null };
    for (const [n, i, keyPath, auto, indexes] of stores) {
      const s = { name: n, id: i, keyPath, auto, indexes: new Map(), live: [], deleted: false };
      for (const [m, k, path, unique, multi] of indexes) {
        const ix = { name: m, id: k, keyPath: path, unique, multi, deleted: false };
        s.indexes.set(m, ix); s.live.push(ix);
      }
      db.stores.set(n, s);
    }
    db.self = new IDBDatabase(SECRET, db);
    databases.set(id, db);
    return db;
  };
  const closeConnection = (db) => {
    if (db.closed) return;
    db.closed = true;
    databases.delete(db.id);
    N.idbClose(db.id);
  };
  const upgrading = (db, how) => {
    if (!db.upgrade) throw refuse('InvalidStateError', how, 'The database is not running a version change transaction.');
    active(db.upgrade, how);
    return db.upgrade;
  };
  /** A key path as an argument: text or a list of texts. */
  const pathOf = (v) => v === null || v === undefined ? null : typeof v === 'object' && callable(v[Symbol.iterator]) ? [...v].map((p) => `${p}`) : `${v}`;
  const checkPath = (path, how) => {
    if (path !== null && !(Array.isArray(path) ? path.length && path.every(isPath) : isPath(path))) throw refuse('SyntaxError', how, 'The keyPath argument contains an invalid key path.');
  };

  class IDBDatabase extends EventTarget {
    constructor(key = 0, s) { secret(key); super(); inner.set(this, s); }
    get name() { return my(this, IDBDatabase).name; }
    get version() { return my(this, IDBDatabase).version; }
    get objectStoreNames() { return newNames(my(this, IDBDatabase).stores.keys()); }
    transaction(storeNames, mode = 'readonly', options = undefined) {
      const db = my(this, IDBDatabase), how = "'transaction' on 'IDBDatabase'";
      need(arguments, 1, 'transaction', 'IDBDatabase');
      const names = storeNames !== null && typeof storeNames === 'object' && callable(storeNames[Symbol.iterator]) ? [...storeNames].map((n) => `${n}`) : [`${storeNames}`];
      mode = oneOf(mode, ['readonly', 'readwrite', 'versionchange'], how, 'IDBTransactionMode');
      const o = dictionary(options, how, 'IDBTransactionOptions');
      const durability = o.durability === undefined ? 'default' : oneOf(o.durability, ['default', 'strict', 'relaxed'], how, 'IDBTransactionDurability');
      if (db.upgrade) throw refuse('InvalidStateError', how, 'A version change transaction is running.');
      if (db.closed) throw refuse('InvalidStateError', how, 'The database connection is closing.');
      const scope = new Map();
      for (const n of names) {
        const s = db.stores.get(n);
        if (!s) throw refuse('NotFoundError', how, 'One of the specified object stores was not found.');
        scope.set(n, s);
      }
      if (!scope.size) throw refuse('InvalidAccessError', how, 'The storeNames parameter was empty.');
      if (mode === 'versionchange') throw new TypeError(`Failed to execute ${how}: The mode provided ('versionchange') is not one of 'readonly' or 'readwrite'.`);
      const id = N.idbBegin(db.id, [...scope.values()].map((s) => s.id), mode === 'readwrite');
      const t = newTransaction({ id, db, mode, durability, scope });
      fresh.push(t);
      return t.self;
    }
    createObjectStore(name, options = undefined) {
      const db = my(this, IDBDatabase), how = "'createObjectStore' on 'IDBDatabase'";
      need(arguments, 1, 'createObjectStore', 'IDBDatabase');
      name = `${name}`;
      const o = dictionary(options, how, 'IDBObjectStoreParameters'), auto = !!o.autoIncrement, keyPath = pathOf(o.keyPath);
      const t = upgrading(db, how);
      checkPath(keyPath, how);
      if (db.stores.has(name)) throw refuse('ConstraintError', how, 'An object store with the specified name already exists.');
      if (auto && (keyPath === '' || Array.isArray(keyPath))) throw refuse('InvalidAccessError', how, 'The autoIncrement option was set but the keyPath option was empty or an array.');
      const s = { name, id: db.nextStore++, keyPath, auto, indexes: new Map(), live: [], deleted: false };
      db.stores.set(name, s);
      s.made = t;
      t.undo.push(() => { s.deleted = true; db.stores.delete(s.name); });
      later(t, () => N.idbStore(t.id, s.id, true));
      return handleOf(t, s);
    }
    deleteObjectStore(name) {
      const db = my(this, IDBDatabase), how = "'deleteObjectStore' on 'IDBDatabase'";
      need(arguments, 1, 'deleteObjectStore', 'IDBDatabase');
      name = `${name}`;
      const t = upgrading(db, how), s = db.stores.get(name);
      if (!s) throw refuse('NotFoundError', how, 'The specified object store was not found.');
      const indexes = s.indexes;
      const set = (gone) => { s.deleted = gone; for (const i of indexes.values()) i.deleted = gone; s.indexes = gone ? new Map() : indexes; if (gone) db.stores.delete(name); else db.stores.set(name, s); };
      set(true);
      t.undo.push(() => set(false));
      later(t, () => N.idbStore(t.id, s.id, false));
    }
    close() { closeConnection(my(this, IDBDatabase)); }
  }
  N.handlers(IDBDatabase.prototype, ['abort', 'close', 'error', 'versionchange']);
  expose('IDBDatabase', IDBDatabase);

  // -- reading --
  // Stores and indexes are read the same way. `h` is what is behind either.
  const usable = (h, how) => {
    if (h.info.deleted || h.store.info.deleted) throw refuse('InvalidStateError', how, 'The object store or index has been deleted.');
    active(h.t, how);
  };
  const scan = (h, r, { reverse = false, unique = false, from = null, most = 0xffffffff, values = false }) =>
    N.idbScan(h.t.id, h.store.info.id, h.isIndex ? h.info.id : 0, r.low, r.high, r.lowOpen, r.highOpen, reverse, unique, from, most, values);
  const first = (h, name, query, values, give) => {
    const how = `'${name}' on '${h.cls.name}'`;
    usable(h, how);
    const r = rangeOf(query, how, false);
    return place(h.t, h.self, () => { const l = scan(h, r, { most: 1, values }); return l.length ? give(l) : undefined; });
  };
  const valueOf = (list) => unpack(list)[0];
  /** What the methods that give several records have in common. */
  const several = (h, name, args, values, give, records = false) => {
    const how = `'${name}' on '${h.cls.name}'`;
    let [query, count] = args, direction = 'next';
    const isOptions = records || query !== null && typeof query === 'object' && !isRange(query) && toKey(query) === undefined;
    if (isOptions) {
      const o = dictionary(query, how, 'IDBGetAllOptions');
      count = o.count;
      if (count !== undefined) count = whole(count, how);
      if (o.direction !== undefined) direction = oneOf(o.direction, DIRECTIONS, how, 'IDBCursorDirection');
      query = o.query;
    } else if (count !== undefined) count = whole(count, how);
    usable(h, how);
    const r = rangeOf(query, how, true);
    return place(h.t, h.self, () => {
      const l = scan(h, r, { reverse: direction.startsWith('prev'), unique: direction.endsWith('unique'), most: count || 0xffffffff, values }), out = [];
      for (let i = 0; i < l.length; i += 3) plainly(out, out.length, give(l[i], l[i + 1], l[i + 2]));
      return out;
    });
  };
  const counted = (h, query) => {
    const how = `'count' on '${h.cls.name}'`;
    usable(h, how);
    const r = rangeOf(query, how, true);
    return place(h.t, h.self, () => N.idbCount(h.t.id, h.store.info.id, h.isIndex ? h.info.id : 0, r.low, r.high, r.lowOpen, r.highOpen));
  };
  const opened = (h, name, query, direction, values) => {
    const how = `'${name}' on '${h.cls.name}'`;
    direction = oneOf(direction, DIRECTIONS, how, 'IDBCursorDirection');
    usable(h, how);
    const range = rangeOf(query, how, true), cls = values ? IDBCursorWithValue : IDBCursor;
    const c = { cls: IDBCursor, h, range, direction, reverse: direction.startsWith('prev'), unique: direction.endsWith('unique'), values, got: false, k: null, p: null };
    const self = place(h.t, h.self, () => iterate(c, null, 1));
    c.request = inner.get(self);
    c.make = () => c.self ??= new cls(SECRET, c);
    return self;
  };
  /** Moves a cursor to the last of the next `n` records behind a place. */
  const iterate = (c, from, n) => {
    const l = scan(c.h, c.range, { reverse: c.reverse, unique: c.unique, from, most: n, values: c.values });
    c.key = c.primary = c.value = undefined;
    c.read = false;
    if (l.length < 3 * n) { c.list = null; c.k = c.p = null; return null; }
    [c.k, c.p, c.list] = l.slice(-3);
    c.got = true;
    return c.make();
  };

  // -- writing --
  const writable = (t, how) => { if (t.mode === 'readonly') throw refuse('ReadOnlyError', how, 'The transaction is read-only.'); };
  /** Takes a value apart while the transaction rests, as getters could run. */
  const copyIn = (t, value, how) => {
    t.state = 'inactive';
    try { return pack(value, [], how); } finally { if (t.state === 'inactive') t.state = 'active'; }
  };
  /** Stores a value. Without a key one is made. */
  const write = (t, s, key, list, value, onlyNew) => {
    let then = null;
    if (s.auto) {
      const now = N.idbNumber(t.id, s.id, null);
      if (key === null) {
        if (now > MOST) throw error('ConstraintError', 'The key generator has run out of keys.');
        then = now === MOST ? Infinity : now + 1;
        key = toKey(now);
        if (s.keyPath !== null) { inject(value(), s.keyPath, now); list = pack(value()); }
      } else if (key[0] === NUMBER) {
        const n = Math.floor(fromKey(key));
        if (n >= now) then = n >= MOST ? Infinity : n + 1;
      }
    }
    const entries = [];
    for (const i of s.live) for (const k of keysFor(i, value())) entries.push(i.id, k);
    const put = N.idbPut(t.id, s.id, key, list, entries, onlyNew);
    if (put === null) throw error('QuotaExceededError', 'Encountered full disk while opening backing store for indexedDB.open.');
    if (!put) throw error('ConstraintError', onlyNew ? 'Key already exists in the object store, or an index has it already and its keys are unique.' : 'Unable to add key to index: at least one key does not satisfy the uniqueness requirements.');
    if (then !== null) N.idbNumber(t.id, s.id, then);
    return fromKey(key);
  };
  const lazy = (list) => { let v, is = false; return () => { if (!is) { v = unpack(list, true)[0]; is = true; } return v; }; };
  const store = (h, name, value, given, onlyNew) => {
    const how = `'${name}' on 'IDBObjectStore'`, { info: s, t } = h;
    usable(h, how);
    writable(t, how);
    if (s.keyPath !== null && given !== undefined) throw refuse('DataError', how, 'The object store uses in-line keys and the key parameter was provided.');
    if (s.keyPath === null && !s.auto && given === undefined) throw refuse('DataError', how, 'The object store uses out-of-line keys and has no key generator and the key parameter was not provided.');
    let key = given === undefined ? null : goodKey(given, how);
    const list = copyIn(t, value, how), copy = lazy(list);
    if (s.keyPath !== null) {
      const v = evaluate(copy(), s.keyPath);
      if (v !== NONE) key = goodKey(v, how);
      else if (!s.auto) throw refuse('DataError', how, "Evaluating the object store's key path did not yield a value.");
      else if (!takesKey(copy(), s.keyPath)) throw refuse('DataError', how, 'A generated key could not be inserted into the value.');
    }
    return place(t, h.self, () => write(t, s, key, list, copy, onlyNew));
  };

  /** The object for a store in a transaction. */
  const handleOf = (t, info) => {
    let h = t.handles.get(info);
    if (!h) {
      h = { cls: IDBObjectStore, info, t, indexes: new Map(), path: Array.isArray(info.keyPath) ? [...info.keyPath] : info.keyPath };
      h.store = h;
      h.self = new IDBObjectStore(SECRET, h);
      t.handles.set(info, h);
    }
    return h.self;
  };
  const indexOf = (h, info) => {
    let i = h.indexes.get(info);
    if (!i) {
      i = { cls: IDBIndex, info, t: h.t, store: h, isIndex: true, path: Array.isArray(info.keyPath) ? [...info.keyPath] : info.keyPath };
      i.self = new IDBIndex(SECRET, i);
      h.indexes.set(info, i);
    }
    return i.self;
  };
  /** Gives a store or index another name. */
  const rename = (h, all, name, what) => {
    const how = `'name' on '${what}'`, t = h.t, info = h.info, old = info.name;
    name = `${name}`;
    if (info.deleted || h.store.info.deleted) throw refuse('InvalidStateError', how, 'It has been deleted.');
    if (!t.open) throw refuse('InvalidStateError', how, 'The database is not running a version change transaction.');
    active(t, how);
    if (name === old) return;
    if (all().has(name)) throw refuse('ConstraintError', how, 'The specified name is already used.');
    const set = (from, to) => { all().delete(from); info.name = to; all().set(to, info); };
    set(old, name);
    if (info.made !== t) t.undo.push(() => set(name, old));
  };

  class IDBObjectStore {
    constructor(key = 0, s) { secret(key); inner.set(this, s); }
    get name() { return my(this, IDBObjectStore).info.name; }
    set name(v) { const h = my(this, IDBObjectStore); rename(h, () => h.t.db.stores, v, 'IDBObjectStore'); }
    get keyPath() { return my(this, IDBObjectStore).path; }
    get indexNames() { return newNames(my(this, IDBObjectStore).info.indexes.keys()); }
    get transaction() { return my(this, IDBObjectStore).t.self; }
    get autoIncrement() { return my(this, IDBObjectStore).info.auto; }
    put(value, key = undefined) { const h = my(this, IDBObjectStore); need(arguments, 1, 'put', 'IDBObjectStore'); return store(h, 'put', value, key, false); }
    add(value, key = undefined) { const h = my(this, IDBObjectStore); need(arguments, 1, 'add', 'IDBObjectStore'); return store(h, 'add', value, key, true); }
    delete(query) {
      const h = my(this, IDBObjectStore), how = "'delete' on 'IDBObjectStore'";
      need(arguments, 1, 'delete', 'IDBObjectStore');
      usable(h, how); writable(h.t, how);
      const r = rangeOf(query, how, false);
      return place(h.t, this, () => N.idbRemove(h.t.id, h.info.id, r.low, r.high, r.lowOpen, r.highOpen));
    }
    clear() {
      const h = my(this, IDBObjectStore), how = "'clear' on 'IDBObjectStore'";
      usable(h, how); writable(h.t, how);
      return place(h.t, this, () => N.idbRemove(h.t.id, h.info.id, null, null, false, false));
    }
    get(query) { const h = my(this, IDBObjectStore); need(arguments, 1, 'get', 'IDBObjectStore'); return first(h, 'get', query, true, (l) => valueOf(l[2])); }
    getKey(query) { const h = my(this, IDBObjectStore); need(arguments, 1, 'getKey', 'IDBObjectStore'); return first(h, 'getKey', query, false, (l) => fromKey(l[1])); }
    getAll(query = undefined, count = undefined) { return several(my(this, IDBObjectStore), 'getAll', [query, count], true, (k, p, v) => valueOf(v)); }
    getAllKeys(query = undefined, count = undefined) { return several(my(this, IDBObjectStore), 'getAllKeys', [query, count], false, (k, p) => fromKey(p)); }
    getAllRecords(options = undefined) { return several(my(this, IDBObjectStore), 'getAllRecords', [options], true, newRecord, true); }
    count(query = undefined) { return counted(my(this, IDBObjectStore), query); }
    openCursor(query = undefined, direction = 'next') { return opened(my(this, IDBObjectStore), 'openCursor', query, direction, true); }
    openKeyCursor(query = undefined, direction = 'next') { return opened(my(this, IDBObjectStore), 'openKeyCursor', query, direction, false); }
    index(name) {
      const h = my(this, IDBObjectStore), how = "'index' on 'IDBObjectStore'";
      need(arguments, 1, 'index', 'IDBObjectStore');
      name = `${name}`;
      if (h.info.deleted) throw refuse('InvalidStateError', how, 'The object store has been deleted.');
      if (h.t.state === 'finished') throw refuse('InvalidStateError', how, 'The transaction has finished.');
      const i = h.info.indexes.get(name);
      if (!i) throw refuse('NotFoundError', how, 'The specified index was not found.');
      return indexOf(h, i);
    }
    createIndex(name, keyPath, options = undefined) {
      const h = my(this, IDBObjectStore), how = "'createIndex' on 'IDBObjectStore'", { info: s, t } = h;
      need(arguments, 2, 'createIndex', 'IDBObjectStore');
      name = `${name}`;
      const path = keyPath === null || keyPath === undefined ? `${keyPath}` : pathOf(keyPath);
      const o = dictionary(options, how, 'IDBIndexParameters'), multi = !!o.multiEntry, unique = !!o.unique;
      if (!t.open) throw refuse('InvalidStateError', how, 'The database is not running a version change transaction.');
      usable(h, how);
      if (s.indexes.has(name)) throw refuse('ConstraintError', how, 'An index with the specified name already exists.');
      checkPath(path, how);
      if (Array.isArray(path) && multi) throw refuse('InvalidAccessError', how, 'The keyPath argument was an array and the multiEntry option is true.');
      const ix = { name, id: t.db.nextIndex++, keyPath: path, unique, multi, deleted: false }, indexes = s.indexes;
      indexes.set(name, ix);
      ix.made = t;
      t.undo.push(() => { ix.deleted = true; indexes.delete(ix.name); });
      later(t, () => {
        N.idbIndex(t.id, s.id, ix.id, unique, true);
        for (let from = null; ;) {
          const l = N.idbScan(t.id, s.id, 0, null, null, false, false, false, false, from, 100, true);
          if (!l.length) break;
          for (let i = 0; i < l.length; i += 3) {
            const keys = keysFor(ix, valueOf(l[i + 2]));
            if (keys.length && !N.idbIndexed(t.id, s.id, ix.id, l[i], keys)) throw error('ConstraintError', `Unable to add key to index '${name}': at least one key does not satisfy the uniqueness requirements.`);
            from = [l[i], l[i + 1], false];
          }
        }
        s.live.push(ix);
      });
      return indexOf(h, ix);
    }
    deleteIndex(name) {
      const h = my(this, IDBObjectStore), how = "'deleteIndex' on 'IDBObjectStore'", { info: s, t } = h;
      need(arguments, 1, 'deleteIndex', 'IDBObjectStore');
      name = `${name}`;
      if (!t.open) throw refuse('InvalidStateError', how, 'The database is not running a version change transaction.');
      usable(h, how);
      const ix = s.indexes.get(name), indexes = s.indexes;
      if (!ix) throw refuse('NotFoundError', how, 'The specified index was not found.');
      ix.deleted = true; indexes.delete(name);
      t.undo.push(() => { ix.deleted = false; indexes.set(name, ix); });
      later(t, () => { s.live = s.live.filter((i) => i !== ix); N.idbIndex(t.id, s.id, ix.id, false, false); });
    }
  }
  const newRecord = (k, p, v) => new IDBRecord(SECRET, { key: fromKey(k), primaryKey: fromKey(p), value: valueOf(v) });
  expose('IDBObjectStore', IDBObjectStore);

  class IDBIndex {
    constructor(key = 0, s) { secret(key); inner.set(this, s); }
    get name() { return my(this, IDBIndex).info.name; }
    set name(v) { const h = my(this, IDBIndex); rename(h, () => h.store.info.indexes, v, 'IDBIndex'); }
    get objectStore() { return my(this, IDBIndex).store.self; }
    get keyPath() { return my(this, IDBIndex).path; }
    get multiEntry() { return my(this, IDBIndex).info.multi; }
    get unique() { return my(this, IDBIndex).info.unique; }
    get(query) { const h = my(this, IDBIndex); need(arguments, 1, 'get', 'IDBIndex'); return first(h, 'get', query, true, (l) => valueOf(l[2])); }
    getKey(query) { const h = my(this, IDBIndex); need(arguments, 1, 'getKey', 'IDBIndex'); return first(h, 'getKey', query, false, (l) => fromKey(l[1])); }
    getAll(query = undefined, count = undefined) { return several(my(this, IDBIndex), 'getAll', [query, count], true, (k, p, v) => valueOf(v)); }
    getAllKeys(query = undefined, count = undefined) { return several(my(this, IDBIndex), 'getAllKeys', [query, count], false, (k, p) => fromKey(p)); }
    getAllRecords(options = undefined) { return several(my(this, IDBIndex), 'getAllRecords', [options], true, newRecord, true); }
    count(query = undefined) { return counted(my(this, IDBIndex), query); }
    openCursor(query = undefined, direction = 'next') { return opened(my(this, IDBIndex), 'openCursor', query, direction, true); }
    openKeyCursor(query = undefined, direction = 'next') { return opened(my(this, IDBIndex), 'openKeyCursor', query, direction, false); }
  }
  expose('IDBIndex', IDBIndex);

  // -- cursors --
  const go = (c, from, n) => {
    c.got = false;
    c.request.done = false;
    place(c.h.t, null, () => iterate(c, from, n), c.request);
  };
  const ready = (c, how) => { if (!c.got) throw refuse('InvalidStateError', how, 'The cursor is being iterated or has iterated past its end.'); };
  class IDBCursor {
    constructor(key = 0, s) { secret(key); inner.set(this, s); }
    get source() { return my(this, IDBCursor).h.self; }
    get direction() { return my(this, IDBCursor).direction; }
    get key() { const c = my(this, IDBCursor); return c.k === null ? undefined : c.key ??= fromKey(c.k); }
    get primaryKey() { const c = my(this, IDBCursor); return c.p === null ? undefined : c.primary ??= fromKey(c.p); }
    get request() { return my(this, IDBCursor).request.self; }
    advance(count) {
      const c = my(this, IDBCursor), how = "'advance' on 'IDBCursor'";
      need(arguments, 1, 'advance', 'IDBCursor');
      count = whole(count, how);
      if (!count) throw new TypeError(`Failed to execute ${how}: A count argument with value 0 (zero) was supplied, must be greater than 0.`);
      cursorUsable(c, how); ready(c, how);
      go(c, [c.k, c.p, false], count);
    }
    continue(key = undefined) {
      const c = my(this, IDBCursor), how = "'continue' on 'IDBCursor'";
      cursorUsable(c, how); ready(c, how);
      if (key === undefined) return go(c, [c.k, c.p, false], 1);
      const k = goodKey(key, how);
      if (c.reverse ? k >= c.k : k <= c.k) throw refuse('DataError', how, "The parameter is not beyond this cursor's position.");
      go(c, [k, c.reverse ? '\xff' : '', true], 1);
    }
    continuePrimaryKey(key, primaryKey) {
      const c = my(this, IDBCursor), how = "'continuePrimaryKey' on 'IDBCursor'";
      need(arguments, 2, 'continuePrimaryKey', 'IDBCursor');
      cursorUsable(c, how);
      if (!c.h.isIndex) throw refuse('InvalidAccessError', how, "The cursor's source is not an index.");
      if (c.unique) throw refuse('InvalidAccessError', how, "The cursor's direction is not 'next' or 'prev'.");
      ready(c, how);
      const k = goodKey(key, how), p = goodKey(primaryKey, how);
      const beyond = k === c.k ? (c.reverse ? p < c.p : p > c.p) : c.reverse ? k < c.k : k > c.k;
      if (!beyond) throw refuse('DataError', how, "The parameters are not beyond this cursor's position.");
      go(c, [k, p, true], 1);
    }
    update(value) {
      const c = my(this, IDBCursor), how = "'update' on 'IDBCursor'", { t, store: { info: s } } = c.h;
      need(arguments, 1, 'update', 'IDBCursor');
      changeable(c, how);
      const list = copyIn(t, value, how), copy = lazy(list), at = c.p;
      if (s.keyPath !== null) {
        const v = evaluate(copy(), s.keyPath);
        if (v === NONE || toKey(v) !== at) throw refuse('DataError', how, "The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.");
      }
      return place(t, this, () => write(t, s, at, list, copy, false));
    }
    delete() {
      const c = my(this, IDBCursor), { t, store: { info: s } } = c.h, at = c.p;
      changeable(c, "'delete' on 'IDBCursor'");
      return place(t, this, () => N.idbRemove(t.id, s.id, at, at, false, false));
    }
  }
  const cursorUsable = (c, how) => {
    active(c.h.t, how);
    if (c.h.info.deleted || c.h.store.info.deleted) throw refuse('InvalidStateError', how, "The cursor's source or effective object store has been deleted.");
  };
  const changeable = (c, how) => {
    active(c.h.t, how); writable(c.h.t, how); cursorUsable(c, how); ready(c, how);
    if (!c.values) throw refuse('InvalidStateError', how, 'The cursor is a key cursor.');
  };
  expose('IDBCursor', IDBCursor);
  class IDBCursorWithValue extends IDBCursor {
    get value() {
      const c = my(this, IDBCursor);
      if (!c.read && c.list) { c.read = true; c.value = valueOf(c.list); }
      return c.value;
    }
  }
  expose('IDBCursorWithValue', IDBCursorWithValue);

  // -- opening --
  const origins = (how) => { if (origin() === 'null') throw refuse('SecurityError', how, 'access to the Indexed Database API is denied in this context.'); };
  const ask = (name, version, remove, bucket) => {
    const s = { name, result: undefined }, self = new IDBOpenDBRequest(SECRET, s), r = inner.get(self);
    r.id = inBucket(bucket, () => N.idbOpen(fromString(name), version, remove));
    opening.set(r.id, r);
    return self;
  };
  class IDBFactory {
    #bucket;
    constructor(key = 0, bucket = 0) { secret(key); this.#bucket = bucket; inner.set(this, { cls: IDBFactory }); }
    open(name, version = undefined) {
      my(this, IDBFactory);
      const how = "'open' on 'IDBFactory'";
      need(arguments, 1, 'open', 'IDBFactory');
      name = `${name}`;
      if (version !== undefined && (version = whole(version, how, MOST - 1)) === 0) throw new TypeError(`Failed to execute ${how}: The version provided must not be 0.`);
      origins(how);
      return ask(name, version ?? null, false, this.#bucket);
    }
    deleteDatabase(name) {
      my(this, IDBFactory);
      need(arguments, 1, 'deleteDatabase', 'IDBFactory');
      name = `${name}`;
      origins("'deleteDatabase' on 'IDBFactory'");
      return ask(name, null, true, this.#bucket);
    }
    async databases() {
      my(this, IDBFactory);
      origins("'databases' on 'IDBFactory'");
      const l = inBucket(this.#bucket, () => N.idbList()), out = [];
      for (let i = 0; i < l.length; i += 2) plainly(out, out.length, { name: fromKey(STRING + l[i]), version: l[i + 1] });
      return out;
    }
    cmp(a, b) {
      my(this, IDBFactory);
      need(arguments, 2, 'cmp', 'IDBFactory');
      const how = "'cmp' on 'IDBFactory'", x = goodKey(a, how), y = goodKey(b, how);
      return x < y ? -1 : x > y ? 1 : 0;
    }
  }
  expose('IDBFactory', IDBFactory);
  const factory = new IDBFactory(SECRET);
  newFactory = (bucket) => new IDBFactory(SECRET, bucket);
  extend(global, { get indexedDB() { return factory; } });

  const news = {
    tick(id) { const t = running.get(id); if (t) { t.ticking = false; advance(t); } },
    start(id) { const t = running.get(id); if (t) { t.started = true; advance(t); } },
    opened(id, connection, version, ...schema) {
      const r = opening.get(id);
      settled(r, newDatabase(connection, r.name, version, schema).self, null);
      send(new Event('success'), [r.self], () => N.idbServed(id));
    },
    refused(id, version) {
      const r = opening.get(id);
      settled(r, undefined, error('VersionError', `The requested version is less than the existing version (${version}).`));
      send(new Event('error', { bubbles: true, cancelable: true }), [r.self], () => N.idbServed(id));
    },
    upgrade(id, connection, tx, oldVersion, newVersion, ...schema) {
      const r = opening.get(id), db = newDatabase(connection, r.name, newVersion, schema);
      const t = newTransaction({ id: tx, db, mode: 'versionchange', durability: 'default', open: r, started: true, busy: true });
      db.upgrade = t;
      t.undo.push(() => { db.version = oldVersion; });
      r.tx = t;
      settled(r, db.self, null);
      send(new IDBVersionChangeEvent('upgradeneeded', { oldVersion, newVersion }), [r.self], (threw) => {
        t.busy = false;
        if (t.state === 'active') {
          t.state = 'inactive';
          if (threw) return abort(t, error('AbortError', 'Uncaught exception in event handler.'));
        }
        next(t);
      });
    },
    deleted(id, oldVersion) {
      const r = opening.get(id);
      settled(r, undefined, null);
      send(new IDBVersionChangeEvent('success', { oldVersion, newVersion: null }), [r.self], () => N.idbServed(id));
    },
    blocked(id, oldVersion, newVersion) {
      send(new IDBVersionChangeEvent('blocked', { oldVersion, newVersion }), [opening.get(id).self]);
    },
    /** The database was deleted while this connection was open. */
    lost(connection) {
      const db = databases.get(connection);
      if (!db) return;
      for (const t of [...running.values()]) if (t.db === db && t.state !== 'finished') abort(t, error('AbortError', 'The connection was closed.'));
      closeConnection(db);
      send(new Event('close'), [db.self]);
    },
    versionchange(connection, oldVersion, newVersion, request) {
      const db = databases.get(connection);
      if (!db) return N.idbHeard(request, connection);
      send(new IDBVersionChangeEvent('versionchange', { oldVersion, newVersion }), [db.self], () => N.idbHeard(request, connection));
    },
  };
  register('idbNews', ([kind, ...rest]) => news[kind](...rest));
}
