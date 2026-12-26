(function (N, global, T) {
'use strict';
// What the parts that have many small interfaces make those with.
const { Object, Reflect, Map, WeakMap, TypeError, Promise, Event, EventTarget, String, secret, SECRET, expose, extend, need, dictionary, call, Math, Number, Symbol } = T;
const callable = (f) => typeof f === 'function', illegal = () => new TypeError('Illegal invocation');

const dbl = (v) => { v = +v; if (v - v !== 0) throw new TypeError('The provided double value is non-finite.'); return v; };
const flt = (v) => Math.fround(dbl(v));
const str = (v) => `${v}`, flag = (v) => !!v, any = (v) => v, uint = (v) => v >>> 0, int = (v) => v | 0;
const orNull = (to) => (v) => v === null ? null : to(v);
const among = (list, what) => (v) => { v = `${v}`; if (!list.includes(v)) throw new TypeError(`The provided value '${v}' is not a valid enum value of type ${what}.`); return v; };
const REQUIRED = {};
/** What a dictionary has, in the order of `members`: name, conversion, and
 * what is there otherwise. */
function read(v, what, members) {
  v = dictionary(v, what);
  const d = {};
  for (const [k, to, other] of members) {
    const x = v[k];
    if (x !== undefined) d[k] = to(x);
    else if (other === REQUIRED) throw new TypeError(`Failed to read the '${k}' property from '${what}': Required member is undefined.`);
    else if (other !== undefined) d[k] = other;
  }
  return d;
}
/** Adds attributes that only tell what `kept` has for an object. */
function attributes(cls, kept, keys) {
  for (const k of keys) extend(cls.prototype, { get [k]() { const d = kept.get(this); if (!d) throw illegal(); return d[k]; } });
}
const plainJSON = (v) => v !== null && typeof v === 'object' && callable(v.toJSON) ? v.toJSON() : v;
/** A class of objects that pages cannot make. Returns what makes them. */
function plain(name, keys, { base = null, json = false, scope = true } = {}) {
  const kept = new WeakMap();
  const C = base ? { [name]: class extends base { constructor(key = 0) { secret(key); super(SECRET); } } }[name] : { [name]: class { constructor(key = 0) { secret(key); } } }[name];
  attributes(C, kept, keys);
  if (json) extend(C.prototype, { toJSON() { const d = kept.get(this); if (!d) throw illegal(); const o = {}; for (const k of keys) o[k] = plainJSON(d[k]); return o; } });
  if (scope) expose(name, C);
  const make = (d) => { const o = new C(SECRET); kept.set(o, d); return o; };
  make.cls = C; make.kept = kept;
  return make;
}
/** A class of events with some more attributes. */
function event(name, members, Base = Event, alias = undefined) {
  const kept = new WeakMap(), must = members.some((m) => m[2] === REQUIRED);
  const C = { [name]: class extends Base {
    constructor(type, init) {
      if (arguments.length < (must ? 2 : 1)) throw new TypeError(`Failed to construct '${name}': ${must ? '2 arguments' : '1 argument'} required, but only ${arguments.length} present.`);
      super(type, init);
      kept.set(this, read(init, `${name}Init`, members));
    }
  } }[name];
  Object.defineProperty(C, 'length', { value: must ? 2 : 1, configurable: true });
  attributes(C, kept, members.map((m) => m[0]));
  expose(name, C, alias ? { alias: [alias] } : {});
  return C;
}

// ---- interfaces from a table ---------------------------------------------

const made = new Map(), kept = new WeakMap();
/** Makes interfaces from lines like
 *
 *     Name : Base | attribute writable= promised~ onevent! method(1 promising{0 .static(1 new(2
 *
 * where a number says how many arguments are required. `how[Name]` has what
 * the methods do, as functions of the state of an object and the arguments;
 * an attribute without such a function is what the state has under its name.
 * `make(…)`, or `new` for what pages can make, gives the state. Gives for each
 * name something that makes objects from a state; `of` gives it back. */
function shapes(text, how = {}) {
  const out = {};
  for (const line of text.trim().split('\n')) {
    const [head, members = ''] = line.split('|'), [name, base] = head.split(':').map((x) => x.trim()), h = how[name] ?? {};
    const list = members.trim().split(/ +/).filter((x) => x), fresh = list.find((m) => m.startsWith('new('));
    const Base = base ? made.get(base) ?? T.classes(base) : null, count = fresh ? Number(fresh.slice(4)) : 0;
    const build = function (self, args) {
      if (args.length < count) throw new TypeError(`Failed to construct '${name}': ${count} argument${count > 1 ? 's' : ''} required, but only ${args.length} present.`);
      return h.new(...args);
    };
    const inside = (a) => a[0] === SECRET;
    const C = { [name]: Base ? class extends Base {
      constructor(...args) {
        if (!fresh || inside(args)) { secret(args[0]); super(...(h.up?.(args[1]) ?? [SECRET, args[1]])); kept.set(this, args[1]); return; }
        const s = build(null, args);
        super(...(h.up?.(s) ?? [SECRET, s])); kept.set(this, s); h.born?.(this, s);
      }
    } : class {
      constructor(...args) {
        if (!fresh || inside(args)) { secret(args[0]); kept.set(this, args[1]); return; }
        const s = build(this, args); kept.set(this, s); h.born?.(this, s);
      }
    } }[name];
    Object.defineProperty(C, 'length', { value: count, configurable: true });
    const state = (o) => { const s = o instanceof C ? kept.get(o) : undefined; if (!s) throw illegal(); return s; };
    const events = [];
    for (const m of list) {
      let [, still, n, kind, least] = /^(\.?)(\w+)([!=~({]?)(\d*)$/.exec(m);
      if (n === 'new') continue;
      const at = still ? C : C.prototype, f = h[n];
      least = Number(least);
      if (kind === '!') { events.push(n.slice(2)); continue; }
      if (kind === '(' || kind === '{') {
        const what = `Failed to execute '${n}' on '${name}': ${least} argument${least > 1 ? 's' : ''} required, but only `;
        const go = (self, args) => {
          const s = still ? null : state(self);
          if (args.length < least) throw new TypeError(`${what}${args.length} present.`);
          return Reflect.apply(f, self, [s, ...args]);
        };
        const g = kind === '(' ? { [n](...args) { return go(this, args); } }[n]
          : { [n](...args) { try { return Promise.resolve(go(this, args)); } catch (e) { return Promise.reject(e); } } }[n];
        extend(at, { [n]: Object.defineProperty(g, 'length', { value: least, configurable: true }) });
      } else {
        // Attributes that are promises do not throw.
        const d = kind === '~' ? { get [n]() { try { const s = state(this); return f ? Reflect.apply(f, this, [s]) : s[n]; } catch (e) { return Promise.reject(e); } } } : { get [n]() { const s = still ? null : state(this); return f ? Reflect.apply(f, this, [s]) : s[n]; } };
        if (kind === '=') {
          const to = h[`${n}=`];
          Object.defineProperty(d, n, { set: { [`set ${n}`](v) { const s = state(this); if (to) { v = Reflect.apply(to, this, [v, s]); if (v === undefined) return; } s[n] = v; } }[`set ${n}`], configurable: true });
        }
        extend(at, d);
      }
    }
    if (events.length) N.handlers(C.prototype, events);
    if (h.toJSON === true) extend(C.prototype, { toJSON() { const s = state(this), o = {}; for (const m of list) if (/^\w+=?$/.test(m)) { const k = m.replace('=', ''); o[k] = plainJSON(this[k]); } return o; } });
    made.set(name, C);
    if (h.hidden !== true) expose(name, C); else expose(name, C, { hidden: true });
    const make = (s = {}) => new C(SECRET, s);
    make.cls = C; make.of = state; make.is = (o) => o instanceof C && kept.has(o);
    out[name] = make;
  }
  return out;
}
return { dbl, flt, str, flag, any, uint, int, orNull, among, REQUIRED, read, attributes, plainJSON, plain, event, shapes, kept };
})
