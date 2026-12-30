(function (N, global, T) {
'use strict';
// Smaller interfaces that pages and workers have in common. This part only
// runs once something of it is used. `T` has what the other parts share.
const { Object, Reflect, Map, Set, WeakMap, TypeError, Promise, Event, EventTarget, Array, String, Number, RegExp, Math, JSON, WeakSet, AbortSignal, setTimeout, clearTimeout, secret, SECRET, expose, error, need, dictionary, call, sequence,
  abortSignal, signalState, setSignal, AbortController, usv, URL, captureSinks, origin, pageParts, isPage } = T;
const out = {};
/** Makes the methods of a class check what they are called on. `lengths` is for
 * those that need fewer arguments than they name. */
function guard(cls, lengths = {}, waits = true) {
  const made = new WeakSet(), p = cls.prototype;
  for (const n of Object.getOwnPropertyNames(p)) {
    const d = Object.getOwnPropertyDescriptor(p, n);
    if (n === 'constructor' || typeof d.value !== 'function') continue;
    const f = d.value, o = { [n](...a) { if (!made.has(this)) { const e = new TypeError('Illegal invocation'); if (waits) return Promise.reject(e); throw e; } return Reflect.apply(f, this, a); } };
    Object.defineProperty(o[n], 'length', { value: lengths[n] ?? f.length, configurable: true });
    Object.defineProperty(p, n, { ...d, value: o[n] });
  }
  const o = new cls(SECRET);
  made.add(o);
  return o;
}

// ---- URL patterns (https://urlpattern.spec.whatwg.org/) ------------------

const COMPONENTS = ['protocol', 'username', 'password', 'hostname', 'port', 'pathname', 'search', 'hash'];
const SPECIAL = { http: '80', https: '443', ws: '80', wss: '443', ftp: '21', file: '' };
const bad = (text) => new TypeError(text);
const isStart = (c) => /^[\p{ID_Start}$_]$/u.test(c), isRest = (c) => /^[\p{ID_Continue}$\u200c\u200d]$/u.test(c);

/** The tokens of a pattern: `[kind, index, text]`. Lenient if it is not known
 * yet to be one. */
function tokens(input, lenient) {
  const c = [...input], l = [];
  let i = 0;
  const wrong = (at, next, text) => { if (!lenient) throw bad(`Invalid pattern '${input}': ${text}`); l.push(['invalid', at, c.slice(at, next).join('')]); i = next; };
  while (i < c.length) {
    const at = i, x = c[i];
    if (x === '*') { l.push(['*', at, '*']); i++; }
    else if (x === '+' || x === '?') { l.push(['modifier', at, x]); i++; }
    else if (x === '\\') {
      if (i === c.length - 1) { wrong(at, i + 1, 'a trailing escape.'); continue; }
      l.push(['escaped', at, c[i + 1]]); i += 2;
    } else if (x === '{') { l.push(['open', at, x]); i++; } else if (x === '}') { l.push(['close', at, x]); i++; }
    else if (x === ':') {
      let k = i + 1;
      while (k < c.length && (k === i + 1 ? isStart(c[k]) : isRest(c[k]))) k++;
      if (k === i + 1) { wrong(at, k, 'a name is missing.'); continue; }
      l.push(['name', at, c.slice(i + 1, k).join('')]); i = k;
    } else if (x === '(') {
      let depth = 1, k = i + 1, failed = '';
      while (k < c.length) {
        const y = c[k];
        if (y.codePointAt(0) > 127) { failed = 'only ASCII is allowed in a regular expression.'; break; }
        if (k === i + 1 && y === '?') { failed = 'a regular expression cannot start with "?".'; break; }
        if (y === '\\') {
          if (k === c.length - 1 || c[k + 1].codePointAt(0) > 127) { failed = 'a bad escape in a regular expression.'; break; }
          k += 2; continue;
        }
        if (y === ')') { if (!--depth) { k++; break; } }
        else if (y === '(') { depth++; if (k === c.length - 1 || c[k + 1] !== '?') { failed = 'capturing groups are not allowed.'; break; } }
        k++;
      }
      if (failed || depth) { wrong(at, failed ? at + 1 : k, failed || 'an unclosed group.'); continue; }
      if (k - i <= 2) { wrong(at, k, 'an empty group.'); continue; }
      l.push(['regexp', at, c.slice(i + 1, k - 1).join('')]); i = k;
    } else { l.push(['char', at, x]); i++; }
  }
  l.push(['end', c.length, '']);
  l.points = c;
  return l;
}

const FULL = '.*', escapeRegExp = (s) => s.replace(/[.+*?^${}()[\]|/\\]/g, '\\$&'), escapePattern = (s) => s.replace(/[+*?:{}()\\]/g, '\\$&');
const segment = (delimiter) => delimiter ? `[^${escapeRegExp(delimiter)}]+?` : '.+?';
/** The parts of a pattern: `{ kind, text, modifier, name, before, after }`. */
function parts(input, options, encode) {
  const l = tokens(input, false), found = [], wild = segment(options.delimiter);
  let i = 0, fixed = '', number = 0;
  const take = (kind) => l[i][0] === kind ? l[i++] : null;
  const settle = () => { if (fixed) { found.push({ kind: 'text', text: encode(fixed), modifier: '' }); fixed = ''; } };
  const modifier = () => (take('modifier') ?? take('*'))?.[2] ?? '';
  const add = (before, name, regexp, after, m) => {
    if (!name && !regexp && !m) { fixed += before; return; }
    settle();
    if (!name && !regexp) { if (before) found.push({ kind: 'text', text: encode(before), modifier: m }); return; }
    let text = !regexp ? wild : regexp[0] === '*' ? FULL : regexp[2], kind = text === wild ? 'segment' : text === FULL ? 'full' : 'regexp';
    if (kind !== 'regexp') text = '';
    const id = name ? name[2] : number++;
    if (found.some((p) => p.name === id)) throw bad(`Invalid pattern '${input}': the name '${String(id)}' is there twice.`);
    found.push({ kind, text, modifier: m, name: id, before: encode(before), after: encode(after) });
  };
  const words = () => { let s = ''; for (;;) { const t = take('char') ?? take('escaped'); if (!t) return s; s += t[2]; } };
  while (i < l.length) {
    const c = take('char'), name = take('name');
    let regexp = take('regexp');
    if (!name && !regexp) regexp = take('*');
    if (name || regexp) {
      let before = c?.[2] ?? '';
      if (before && before !== options.prefix) { fixed += before; before = ''; }
      settle();
      add(before, name, regexp, '', modifier());
      continue;
    }
    const plain = c ?? take('escaped');
    if (plain) { fixed += plain[2]; continue; }
    if (take('open')) {
      const before = words(), name = take('name'), regexp = take('regexp') ?? (name ? null : take('*')), after = words();
      if (!take('close')) throw bad(`Invalid pattern '${input}': a "}" is missing.`);
      add(before, name, regexp, after, modifier());
      continue;
    }
    settle();
    if (!take('end')) throw bad(`Invalid pattern '${input}': '${l[i][2]}' is not expected at ${l[i][1]}.`);
  }
  return found;
}
function toRegExp(list, options) {
  let s = '^';
  const names = [];
  for (const p of list) {
    const m = p.modifier;
    if (p.kind === 'text') { s += m ? `(?:${escapeRegExp(p.text)})${m}` : escapeRegExp(p.text); continue; }
    names.push(String(p.name));
    const text = p.kind === 'segment' ? segment(options.delimiter) : p.kind === 'full' ? FULL : p.text;
    const a = escapeRegExp(p.before), b = escapeRegExp(p.after);
    if (!a && !b) s += !m || m === '?' ? `(${text})${m}` : `((?:${text})${m})`;
    else if (!m || m === '?') s += `(?:${a}(${text})${b})${m}`;
    else s += `(?:${a}((?:${text})(?:${b}${a}(?:${text}))*)${b})${m === '*' ? '?' : ''}`;
  }
  return [`${s}$`, names];
}
function toPattern(list, options) {
  let s = '';
  list.forEach((p, i) => {
    const m = p.modifier;
    if (p.kind === 'text') { s += m ? `{${escapePattern(p.text)}}${m}` : escapePattern(p.text); return; }
    const own = typeof p.name === 'string', next = list[i + 1], last = list[i - 1];
    let group = p.after !== '' || p.before !== '' && p.before !== options.prefix;
    if (!group && own && p.kind === 'segment' && !m && next && !next.before && !next.after) group = next.kind === 'text' ? isRest([...next.text][0] ?? '') : typeof next.name === 'number';
    if (!group && !p.before && last?.kind === 'text' && last.text.at(-1) === options.prefix && options.prefix) group = true;
    if (group) s += '{';
    s += escapePattern(p.before);
    if (own) s += `:${p.name}`;
    if (p.kind === 'regexp') s += `(${p.text})`;
    else if (p.kind === 'segment' && !own) s += `(${segment(options.delimiter)})`;
    else if (p.kind === 'full') s += !own && (!last || last.kind === 'text' || last.modifier || group || p.before) ? '*' : `(${FULL})`;
    if (p.kind === 'segment' && own && p.after && isRest([...p.after][0])) s += '\\';
    s += escapePattern(p.after);
    if (group) s += '}';
    s += m;
  });
  return s;
}

const strip = (s) => s.replace(/[\t\n\r]/g, '');
const through = (name, base) => (v) => { if (!v) return ''; const u = new URL(base); u[name] = v; return u[name]; };
const encodes = {
  protocol(v) { if (!v) return ''; const p = N.url(`${v}://dummy.invalid/`); if (!p || /[^a-z0-9+.-]/i.test(strip(v))) throw bad(`Invalid protocol '${v}'.`); return p[2].slice(0, -1); },
  username: through('username', 'https://dummy.invalid/'),
  password: through('password', 'https://dummy.invalid/'),
  hostname(v) {
    if (!v) return '';
    v = strip(v);
    v = v.split(/[#/?\\]/)[0];
    const p = /^\[/.test(v) || !/[@:]/.test(v) ? N.url(`https://${v}/`) : null;
    if (!p || p[7]) throw bad(`Invalid hostname '${v}'.`);
    return p[6];
  },
  address(v) { if (/[^0-9a-f[\]:]/i.test(v)) throw bad(`Invalid hostname '${v}'.`); return v.toLowerCase(); },
  port(v, protocol) {
    if (!v) return '';
    const d = /^\d+/.exec(strip(v))?.[0];
    if (d === undefined || Number(d) > 65535) throw bad(`Invalid port '${v}'.`);
    return protocol !== undefined && SPECIAL[protocol] === String(Number(d)) ? '' : String(Number(d));
  },
  pathname(v) { if (!v) return ''; const u = new URL('https://dummy.invalid/'), rooted = v[0] === '/'; u.pathname = rooted ? v : `/-${v}`; return rooted ? u.pathname : u.pathname.slice(2); },
  opaque(v) { return v ? (N.url(`data:${v.replace(/\?/g, '%3F').replace(/#/g, '%23')}x`)?.[8] ?? 'x').slice(0, -1) : ''; },
  search(v) { const u = new URL('https://dummy.invalid/'); if (!v) return ''; u.search = `?${v}`; return u.search.slice(1); },
  hash(v) { const u = new URL('https://dummy.invalid/'); if (!v) return ''; u.hash = `#${v}`; return u.hash.slice(1); },
};
const PLAIN = { delimiter: '', prefix: '' }, HOST = { delimiter: '.', prefix: '' }, PATH = { delimiter: '/', prefix: '/' };
function compile(input, options, encode, ignoreCase = false) {
  const list = parts(input, options, encode), [source, names] = toRegExp(list, options);
  let regexp;
  try { regexp = new RegExp(source, ignoreCase ? 'vi' : 'v'); } catch { throw bad(`Invalid pattern '${input}': the regular expression is not valid.`); }
  return { pattern: toPattern(list, options), regexp, names, own: list.some((p) => p.kind === 'regexp') };
}
const matchesSpecial = (c) => Object.keys(SPECIAL).some((s) => c.regexp.test(s));

/** Takes the components out of a pattern in one string. */
function splitPattern(input) {
  const l = tokens(input, true), r = {};
  let i = 0, from = 0, step = 1, state = 'init', depth = 0, brackets = 0, special = false;
  const is = (at, text) => { const t = l[at]; return !!t && t[2] === text && (t[0] === 'char' || t[0] === 'escaped' || t[0] === 'invalid'); };
  const search = () => { if (is(i, '?')) return true; if (l[i][2] !== '?') return false; const p = l[i - 1]; return !p || !['name', 'regexp', 'close', '*'].includes(p[0]); };
  const text = () => { const a = l[from][1], b = l[i][1]; return l.points.slice(a, b).join(''); };
  const change = (to, skip) => {
    if (state !== 'init' && state !== 'authority' && state !== 'done') r[state] = text();
    if (state !== 'init' && to !== 'done') {
      if (['protocol', 'authority', 'username', 'password'].includes(state) && ['port', 'pathname', 'search', 'hash'].includes(to) && r.hostname === undefined) r.hostname = '';
      if (['protocol', 'authority', 'username', 'password', 'hostname', 'port'].includes(state) && (to === 'search' || to === 'hash') && r.pathname === undefined) r.pathname = special ? '/' : '';
      if (['protocol', 'authority', 'username', 'password', 'hostname', 'port', 'pathname'].includes(state) && to === 'hash' && r.search === undefined) r.search = '';
    }
    state = to; i += skip; from = i; step = 0;
  };
  const rewind = () => { i = from; step = 0; };
  while (i < l.length) {
    step = 1;
    if (l[i][0] === 'end') {
      if (state === 'init') { rewind(); if (is(i, '#')) change('hash', 1); else if (search()) change('search', 1); else change('pathname', 0); i += step; continue; }
      if (state === 'authority') { rewind(); change('hostname', 0); i += step; continue; }
      change('done', 0);
      break;
    }
    if (l[i][0] === 'open') { depth++; i += step; continue; }
    if (depth > 0) { if (l[i][0] === 'close') depth--; else { i += step; continue; } }
    const slashes = () => is(i + 1, '/') && is(i + 2, '/');
    switch (state) {
      case 'init': if (is(i, ':')) { rewind(); state = 'protocol'; } break;
      case 'protocol':
        if (is(i, ':')) {
          special = matchesSpecial(compile(text(), PLAIN, encodes.protocol));
          let to = 'pathname', skip = 1;
          if (slashes()) { to = 'authority'; skip = 3; } else if (special) to = 'authority';
          change(to, skip);
        }
        break;
      case 'authority':
        if (is(i, '@')) { rewind(); state = 'username'; } else if (is(i, '/') || search() || is(i, '#')) { rewind(); state = 'hostname'; }
        break;
      case 'username': if (is(i, ':')) change('password', 1); else if (is(i, '@')) change('hostname', 1); break;
      case 'password': if (is(i, '@')) change('hostname', 1); break;
      case 'hostname':
        if (is(i, '[')) brackets++; else if (is(i, ']')) brackets--;
        else if (is(i, ':') && !brackets) change('port', 1); else if (is(i, '/')) change('pathname', 0); else if (search()) change('search', 1); else if (is(i, '#')) change('hash', 1);
        break;
      case 'port': if (is(i, '/')) change('pathname', 0); else if (search()) change('search', 1); else if (is(i, '#')) change('hash', 1); break;
      case 'pathname': if (search()) change('search', 1); else if (is(i, '#')) change('hash', 1); break;
      case 'search': if (is(i, '#')) change('hash', 1); break;
    }
    i += step;
  }
  if (r.hostname !== undefined && r.port === undefined) r.port = '';
  return r;
}

/** Brings the members of a dictionary into order, for a pattern or for a URL. */
function process(init, pattern, given = {}) {
  const r = { ...given };
  let base = null;
  const esc = (s) => pattern ? escapePattern(s) : s;
  if (init.baseURL !== undefined) {
    base = N.url(init.baseURL);
    if (!base) throw bad(`Invalid base URL '${init.baseURL}'.`);
    const [, , protocol, username, password, , hostname, port, pathname, search, hash] = base, some = (...l) => l.some((n) => init[n] !== undefined);
    if (!some('protocol')) r.protocol = esc(protocol.slice(0, -1));
    if (!pattern && !some('protocol', 'hostname', 'port', 'username')) r.username = username;
    if (!pattern && !some('protocol', 'hostname', 'port', 'username', 'password')) r.password = password;
    if (!some('protocol', 'hostname')) r.hostname = esc(hostname);
    if (!some('protocol', 'hostname', 'port')) r.port = port;
    if (!some('protocol', 'hostname', 'port', 'pathname')) r.pathname = esc(pathname);
    if (!some('protocol', 'hostname', 'port', 'pathname', 'search')) r.search = esc(search.slice(1));
    if (!some('protocol', 'hostname', 'port', 'pathname', 'search', 'hash')) r.hash = esc(hash.slice(1));
  }
  if (init.protocol !== undefined) { const v = init.protocol.replace(/:$/, ''); r.protocol = pattern ? v : encodes.protocol(v); }
  const special = r.protocol !== undefined && has(SPECIAL, r.protocol);
  for (const n of ['username', 'password']) if (init[n] !== undefined) r[n] = pattern ? init[n] : encodes[n](init[n]);
  if (init.hostname !== undefined) r.hostname = pattern ? init.hostname : encodes.hostname(init.hostname);
  if (init.port !== undefined) r.port = pattern ? init.port : encodes.port(init.port, r.protocol);
  if (init.pathname !== undefined) {
    let v = init.pathname;
    const rooted = v[0] === '/' || pattern && (/^(\\|\{)\//.test(v));
    if (base && !(N.url(`${base[2]}x`)?.[8] === 'x' && base[8][0] !== '/') && !rooted) { const p = base[8], at = p.lastIndexOf('/'); if (at >= 0) v = esc(p.slice(0, at + 1)) + v; }
    r.pathname = pattern ? v : special || !r.protocol ? encodes.pathname(v) : v[0] === '/' ? encodes.pathname(v) : encodes.opaque(v);
  }
  if (init.search !== undefined) { const v = init.search.replace(/^\?/, ''); r.search = pattern ? v : encodes.search(v); }
  if (init.hash !== undefined) { const v = init.hash.replace(/^#/, ''); r.hash = pattern ? v : encodes.hash(v); }
  return r;
}
const has = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
const readInit = (v) => { const o = dictionary(v, 'URLPatternInit'), r = {}; for (const n of ['baseURL', ...COMPONENTS].sort()) if (o[n] !== undefined) r[n] = usv(`${o[n]}`); return r; };

class URLPattern {
  #c; #ignore;
  constructor(input = {}, baseURL = undefined, options = undefined) {
    if (typeof baseURL === 'object' && baseURL !== null || arguments.length === 2 && baseURL === undefined) { options = baseURL; baseURL = undefined; }
    this.#ignore = !!dictionary(options, 'URLPatternOptions').ignoreCase;
    if (baseURL !== undefined) baseURL = usv(`${baseURL}`);
    let init;
    if (typeof input === 'object' || input === undefined) {
      init = readInit(input);
      if (baseURL !== undefined) throw bad("Failed to construct 'URLPattern': Invalid second argument baseURL provided with a URLPatternInit input. Use the URLPatternInit.baseURL property instead.");
    } else {
      init = splitPattern(usv(`${input}`));
      if (baseURL === undefined && init.protocol === undefined) throw bad("Failed to construct 'URLPattern': Relative constructor string must have one of: base URL, protocol.");
      if (baseURL !== undefined) init.baseURL = baseURL;
    }
    const p = process(init, true);
    for (const n of COMPONENTS) p[n] ??= '*';
    if (has(SPECIAL, p.protocol) && p.port === SPECIAL[p.protocol]) p.port = '';
    const c = this.#c = {}, ignore = this.#ignore;
    c.protocol = compile(p.protocol, PLAIN, encodes.protocol);
    c.username = compile(p.username, PLAIN, encodes.username);
    c.password = compile(p.password, PLAIN, encodes.password);
    c.hostname = compile(p.hostname, HOST, /^(\[|\{\[|\\\[)/.test(p.hostname) ? encodes.address : encodes.hostname);
    c.port = compile(p.port, PLAIN, encodes.port);
    c.pathname = matchesSpecial(c.protocol) ? compile(p.pathname, PATH, encodes.pathname, ignore) : compile(p.pathname, PLAIN, encodes.opaque, ignore);
    c.search = compile(p.search, PLAIN, encodes.search, ignore);
    c.hash = compile(p.hash, PLAIN, encodes.hash, ignore);
  }
  #match(input, baseURL, name) {
    const inputs = [];
    let r = Object.fromEntries(COMPONENTS.map((n) => [n, '']));
    if (typeof input === 'object') {
      if (baseURL !== undefined) throw bad(`Failed to execute '${name}' on 'URLPattern': Invalid second argument baseURL provided with a URLPatternInit input. Use the URLPatternInit.baseURL property instead.`);
      const init = readInit(input);
      inputs.push(init);
      try { r = process(init, false, r); } catch { return null; }
    } else {
      input = usv(`${input}`); inputs.push(input);
      if (baseURL !== undefined) inputs.push(baseURL = usv(`${baseURL}`));
      const p = baseURL === undefined ? N.url(input) : N.url(baseURL) && N.url(input, baseURL);
      if (!p) return null;
      const [, , protocol, username, password, , hostname, port, pathname, search, hash] = p;
      r = { protocol: protocol.slice(0, -1), username, password, hostname, port, pathname, search: search.slice(1), hash: hash.slice(1) };
    }
    const out = { inputs };
    for (const n of COMPONENTS) {
      const m = this.#c[n].regexp.exec(r[n]);
      if (!m) return null;
      const groups = {};
      this.#c[n].names.forEach((g, i) => { groups[g] = m[i + 1]; });
      out[n] = { input: r[n], groups };
    }
    return out;
  }
  test(input = {}, baseURL = undefined) { return this.#match(input, baseURL, 'test') !== null; }
  exec(input = {}, baseURL = undefined) { return this.#match(input, baseURL, 'exec'); }
  get protocol() { return this.#c.protocol.pattern; } get username() { return this.#c.username.pattern; } get password() { return this.#c.password.pattern; } get hostname() { return this.#c.hostname.pattern; }
  get port() { return this.#c.port.pattern; } get pathname() { return this.#c.pathname.pattern; } get search() { return this.#c.search.pattern; } get hash() { return this.#c.hash.pattern; }
  get hasRegExpGroups() { return COMPONENTS.some((n) => this.#c[n].own); }
}
expose('URLPattern', URLPattern);

// ---- tasks with priorities (https://wicg.github.io/scheduling-apis/) -----

const PRIORITIES = ['user-blocking', 'user-visible', 'background'];
const priority = (v, how) => { v = `${v}`; if (!PRIORITIES.includes(v)) throw new TypeError(`${how}: Failed to read the 'priority' property from '${how.includes('TaskController') ? 'TaskControllerInit' : 'SchedulerPostTaskOptions'}': The provided value '${v}' is not a valid enum value of type TaskPriority.`); return v; };
/** The priority of a signal, and who follows it. */
const taskStates = new WeakMap(), taskState = (s) => { const t = taskStates.get(s); if (!t) throw new TypeError('Illegal invocation'); return t; };
class TaskPriorityChangeEvent extends Event {
  #p;
  constructor(type, init) {
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'TaskPriorityChangeEvent': 2 arguments required, but only ${arguments.length} present.`);
    super(type, init);
    const { previousPriority: p } = dictionary(init, 'TaskPriorityChangeEventInit');
    if (p === undefined) throw new TypeError("Failed to construct 'TaskPriorityChangeEvent': Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': Required member is undefined.");
    this.#p = priority(p, "Failed to construct 'TaskPriorityChangeEvent'");
  }
  get previousPriority() { return this.#p; }
}
class TaskSignal extends AbortSignal {
  get priority() { return taskState(this).priority; }
  static any(signals, init = undefined) {
    const s = new TaskSignal(SECRET), l = sequence(signals), how = "Failed to execute 'any' on 'TaskSignal'";
    for (const o of l) if (!(o instanceof AbortSignal)) throw new TypeError(`${how}: Failed to convert value to 'AbortSignal'.`);
    const p = dictionary(init, 'TaskSignalAnyInit').priority, from = p instanceof AbortSignal ? p : null;
    if (from && !(from instanceof TaskSignal)) throw new TypeError(`${how}: Failed to read the 'priority' property.`);
    const state = { priority: from ? from.priority : p === undefined ? 'user-visible' : priority(p, how), followers: [], changing: false, fixed: !from || taskState(from).fixed };
    taskStates.set(s, state);
    if (from && !state.fixed) taskState(from).followers.push(s);
    const done = l.find((o) => o.aborted), own = signalState(s);
    if (done) { own.aborted = true; own.reason = done.reason; } else for (const o of l) signalState(o).steps.push(() => abortSignal(s, o.reason));
    return s;
  }
}
N.handlers(TaskSignal.prototype, ['prioritychange']);
function changePriority(signal, p) {
  const s = taskState(signal);
  if (s.changing) throw error('NotAllowedError', "Failed to execute 'setPriority' on 'TaskController': Cannot change priority when a prioritychange event is in progress.");
  if (s.priority === p) return;
  s.changing = true;
  const previousPriority = s.priority;
  s.priority = p;
  arrange();
  N.fire(signal, new TaskPriorityChangeEvent('prioritychange', { previousPriority }));
  for (const f of s.followers) changePriority(f, p);
  s.changing = false;
}
class TaskController extends AbortController {
  constructor(init = undefined) {
    super();
    const signal = new TaskSignal(SECRET);
    setSignal(this, signal);
    const p = dictionary(init, 'TaskControllerInit').priority;
    taskStates.set(signal, { priority: p === undefined ? 'user-visible' : priority(p, "Failed to construct 'TaskController'"), followers: [], changing: false, fixed: false });
  }
  setPriority(p) { need(arguments, 1, 'setPriority', 'TaskController'); changePriority(this.signal, priority(p, "Failed to execute 'setPriority' on 'TaskController'")); }
}
expose('TaskPriorityChangeEvent', TaskPriorityChangeEvent); expose('TaskSignal', TaskSignal); expose('TaskController', TaskController);

/** What waits: `{ run, signal, priority, resumes, number }`. */
let queue = [], number = 0, awake = false, current = null;
const rank = (t) => PRIORITIES.indexOf(t.signal && taskStates.has(t.signal) && !t.priority ? t.signal.priority : t.priority ?? 'user-visible') * 2 - (t.resumes ? 1 : 0);
const arrange = () => { queue.sort((a, b) => rank(a) - rank(b) || a.number - b.number); };
const channel = new global.MessageChannel();
channel.port1.onmessage = () => {
  const t = queue.shift();
  awake = queue.length > 0;
  if (awake) channel.port2.postMessage(0);
  t?.run();
};
const put = (t) => { t.number = ++number; queue.push(t); arrange(); if (!awake) { awake = true; channel.port2.postMessage(0); } };
class Scheduler {
  constructor(key = 0) { secret(key); }
  postTask(callback, options = undefined) {
    const how = "Failed to execute 'postTask' on 'Scheduler'";
    try {
      need(arguments, 1, 'postTask', 'Scheduler');
      if (typeof callback !== 'function') throw new TypeError(`${how}: parameter 1 is not of type 'Function'.`);
      const o = dictionary(options, 'SchedulerPostTaskOptions'), signal = o.signal, p = o.priority === undefined ? undefined : priority(o.priority, how);
      if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError(`${how}: Failed to read the 'signal' property from 'SchedulerPostTaskOptions': Failed to convert value to 'AbortSignal'.`);
      let delay = o.delay === undefined ? 0 : Number(o.delay);
      if (!(delay >= 0 && delay <= 9007199254740991)) throw new TypeError(`${how}: Failed to read the 'delay' property from 'SchedulerPostTaskOptions': Value is outside the 'unsigned long long' value range.`);
      delay = Math.trunc(delay);
      if (signal?.aborted) return Promise.reject(signal.reason);
      const { promise, resolve, reject } = Promise.withResolvers();
      let timer = 0;
      const t = {
        signal, priority: p, resumes: false,
        run() {
          const before = current;
          current = t;
          try { resolve(T.timedCall('SchedulerPostTaskCallback', callback, undefined)); } catch (e) { reject(e); }
          drop();
          Promise.resolve().then(() => {}).then(() => { if (current === t) current = before; });
        },
      };
      const stop = () => { clearTimeout(timer); queue = queue.filter((x) => x !== t); reject(signal.reason); };
      const drop = () => { if (signal) { const s = signalState(signal), i = s.steps.indexOf(stop); if (i >= 0) s.steps.splice(i, 1); } };
      if (signal) signalState(signal).steps.push(stop);
      if (delay > 0) timer = setTimeout(() => put(t), delay); else put(t);
      return promise;
    } catch (e) { return Promise.reject(e); }
  }
  yield() {
    const { promise, resolve, reject } = Promise.withResolvers(), from = current, signal = from?.signal;
    if (signal?.aborted) return Promise.reject(signal.reason);
    const t = { signal, priority: from?.priority, resumes: true, run() { drop(); current = from; resolve(); Promise.resolve().then(() => {}).then(() => {}).then(() => { if (current === from) current = null; }); } };
    const stop = () => { queue = queue.filter((x) => x !== t); reject(signal.reason); };
    const drop = () => { if (signal) { const s = signalState(signal), i = s.steps.indexOf(stop); if (i >= 0) s.steps.splice(i, 1); } };
    if (signal) signalState(signal).steps.push(stop);
    put(t);
    return promise;
  }
}
expose('Scheduler', Scheduler);
out.scheduler = guard(Scheduler, { postTask: 1 });

// ---- what can be played ---------------------------------------------------

class MediaCapabilities {
  constructor(key = 0) { secret(key); }
  async decodingInfo(configuration) {
    need(arguments, 1, 'decodingInfo', 'MediaCapabilities');
    const c = readMedia(configuration, 'decodingInfo', ['file', 'media-source', 'webrtc']);
    const good = c.list.every((t) => N.canPlay(t.contentType, c.type === 'media-source') === 2), easy = good && !(c.video && c.video.width * c.video.height * c.video.framerate > 3840 * 2160 * 60);
    return { keySystemAccess: null, powerEfficient: easy, smooth: easy, supported: good, configuration: c.given };
  }
  async encodingInfo(configuration) {
    need(arguments, 1, 'encodingInfo', 'MediaCapabilities');
    const c = readMedia(configuration, 'encodingInfo', ['record', 'webrtc']), good = c.type === 'record' && c.list.every((t) => global.MediaRecorder?.isTypeSupported(t.contentType));
    return { powerEfficient: false, smooth: good, supported: good, configuration: c.given };
  }
}
function readMedia(v, name, types) {
  const how = `Failed to execute '${name}' on 'MediaCapabilities'`, o = dictionary(v, 'MediaConfiguration'), given = {};
  const must = (o, k, what) => { if (o[k] === undefined) throw new TypeError(`${how}: Failed to read the '${k}' property from '${what}': Required member is undefined.`); return o[k]; };
  const type = `${must(o, 'type', 'MediaConfiguration')}`;
  if (!types.includes(type)) throw new TypeError(`${how}: The provided value '${type}' is not a valid enum value of type ${name === 'decodingInfo' ? 'MediaDecodingType' : 'MediaEncodingType'}.`);
  const list = [];
  const read = (kind, what, numbers) => {
    if (o[kind] === undefined) return undefined;
    const c = dictionary(o[kind], what), r = { contentType: `${must(c, 'contentType', what)}` };
    for (const [n, needed] of numbers) if (needed || c[n] !== undefined) { r[n] = typeof c[n] === 'string' && n === 'channels' ? c[n] : Number(must(c, n, what)); if (r[n] !== r[n] || r[n] === Infinity) throw new TypeError(`${how}: The provided double value is non-finite.`); }
    if (type !== 'webrtc' && !new RegExp(`^(${kind}|application)/[\\w.+-]+\\s*(;\\s*codecs\\s*=\\s*("[^",]+"|[^",;\\s]+)\\s*)?$`, 'i').test(r.contentType)) throw new TypeError(`${how}: The ${kind} configuration dictionary is not valid.`);
    if (kind === 'video' && !(r.framerate > 0)) throw new TypeError(`${how}: The video configuration dictionary is not valid.`);
    list.push(r);
    given[kind] = r;
    return r;
  };
  const audio = read('audio', 'AudioConfiguration', [['channels', false], ['bitrate', false], ['samplerate', false]]);
  const video = read('video', 'VideoConfiguration', [['width', true], ['height', true], ['bitrate', true], ['framerate', true]]);
  if (!audio && !video) throw new TypeError(`${how}: The configuration dictionary has neither |video| nor |audio| specified and needs at least one of them.`);
  given.type = type;
  return { type, list, audio, video, given };
}
expose('MediaCapabilities', MediaCapabilities);
out.mediaCapabilities = guard(MediaCapabilities);

if (!global.isSecureContext) return out;

// ---- locks (https://w3c.github.io/web-locks/) -----------------------------

const lockStates = new WeakMap(), lockState = (l) => { const s = lockStates.get(l); if (!s) throw new TypeError('Illegal invocation'); return s; };
class Lock { constructor(key = 0) { secret(key); } get name() { return lockState(this).name; } get mode() { return lockState(this).mode; } }
expose('Lock', Lock);
const inert = () => error('InvalidStateError', 'The document is not active.');
let lockId = 0x50000000;
class LockManager {
  constructor(key = 0) { secret(key); }
  async request(name, options, callback) {
    const how = "Failed to execute 'request' on 'LockManager'";
    need(arguments, 2, 'request', 'LockManager');
    name = `${name}`;
    if (arguments.length === 2) { callback = options; options = undefined; }
    if (typeof callback !== 'function') throw new TypeError(`${how}: parameter ${arguments.length === 2 ? 2 : 3} is not of type 'Function'.`);
    const o = dictionary(options, 'LockOptions'), some = !!o.ifAvailable, mode = o.mode === undefined ? 'exclusive' : `${o.mode}`, signal = o.signal, steal = !!o.steal;
    if (mode !== 'exclusive' && mode !== 'shared') throw new TypeError(`${how}: Failed to read the 'mode' property from 'LockOptions': The provided value '${mode}' is not a valid enum value of type LockMode.`);
    if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError(`${how}: Failed to read the 'signal' property from 'LockOptions': Failed to convert value to 'AbortSignal'.`);
    if (!N.isActive()) throw inert();
    if (origin() === 'null') throw error('SecurityError', `${how}: Access to the Locks API is denied in this context.`);
    if (name[0] === '-') throw error('NotSupportedError', `${how}: Names cannot start with '-'.`);
    if (steal && some) throw error('NotSupportedError', `${how}: The 'steal' and 'ifAvailable' options cannot be used together.`);
    if (steal && mode !== 'exclusive') throw error('NotSupportedError', `${how}: The 'steal' option may only be used with 'exclusive' locks.`);
    if (signal && (steal || some)) throw error('NotSupportedError', `${how}: The 'signal' and '${steal ? 'steal' : 'ifAvailable'}' options cannot be used together.`);
    if (signal?.aborted) throw signal.reason;
    const id = ++lockId, { promise, resolve, reject } = Promise.withResolvers();
    let held = false;
    const stop = () => { if (held) return; captureSinks.delete(id); N.lockDrop(id); reject(signal.reason); };
    captureSinks.set(id, () => {
      const state = N.lockState(id);
      if (state === 'stolen') { captureSinks.delete(id); reject(error('AbortError', "Lock broken by another request with the 'steal' option.")); return; }
      if (held || !state) return;
      held = true;
      if (signal) { const s = signalState(signal), i = s.steps.indexOf(stop); if (i >= 0) s.steps.splice(i, 1); }
      let lock = null;
      if (state === 'held') { lock = new Lock(SECRET); lockStates.set(lock, { name, mode }); } else captureSinks.delete(id);
      // The lock is given back when what the function made is done.
      const r = new Promise((f) => f(callback(lock))), over = () => { captureSinks.delete(id); if (lock) N.lockDrop(id); };
      r.then((v) => { over(); resolve(v); }, (e) => { over(); reject(e); });
    });
    if (signal) signalState(signal).steps.push(stop);
    N.lockAsk(id, JSON.stringify(name), mode === 'exclusive', some, steal);
    return promise;
  }
  async query() {
    if (!N.isActive()) throw inert();
    if (origin() === 'null') throw error('SecurityError', "Failed to execute 'query' on 'LockManager': Access to the Locks API is denied in this context.");
    const l = N.lockQuery(), r = { held: [], pending: [] };
    await Promise.resolve();
    for (let i = 0; i < l.length; i += 4) r[l[i] ? 'held' : 'pending'].push({ clientId: l[i + 3], mode: l[i + 2] ? 'exclusive' : 'shared', name: JSON.parse(l[i + 1]) });
    return r;
  }
}
expose('LockManager', LockManager);
out.locks = guard(LockManager, { request: 2 });

// ---- storage --------------------------------------------------------------

class StorageManager {
  constructor(key = 0) { secret(key); }
  async estimate() {
    if (origin() === 'null') throw new TypeError("Failed to execute 'estimate' on 'StorageManager': The operation is not supported in this context.");
    const [free, ...used] = N.storageUse(), usageDetails = {};
    ['indexedDB', 'caches', 'serviceWorkerRegistrations', 'fileSystem'].forEach((n, i) => { if (used[i]) usageDetails[n] = used[i]; });
    return { quota: Math.floor(free * 0.6), usage: used.reduce((a, b) => a + b, 0), usageDetails };
  }
  async getDirectory() { if (!(this instanceof StorageManager)) throw new TypeError('Illegal invocation'); return T.filesPart().getDirectory(); }
  async persisted() { if (origin() === 'null') throw new TypeError("Failed to execute 'persisted' on 'StorageManager': The operation is not supported in this context."); return false; }
}
if (isPage) T.extend(StorageManager.prototype, { async persist() { if (origin() === 'null') throw new TypeError("Failed to execute 'persist' on 'StorageManager': The operation is not supported in this context."); return false; } });
expose('StorageManager', StorageManager);
out.storage = guard(StorageManager);
if (isPage) {
  // The old way to ask the same, which pages still use to learn the quota.
  class DeprecatedStorageQuota {
    constructor(key = 0) { secret(key); }
    queryUsageAndQuota(done, failed) {
      need(arguments, 1, 'queryUsageAndQuota', 'DeprecatedStorageQuota');
      if (typeof done !== 'function') throw new TypeError("Failed to execute 'queryUsageAndQuota' on 'DeprecatedStorageQuota': parameter 1 is not of type 'Function'.");
      const [free, ...used] = N.storageUse();
      global.setTimeout(done, 0, used.reduce((a, b) => a + b, 0), Math.floor(free * 0.6));
    }
    requestQuota(bytes, done, failed) {
      need(arguments, 1, 'requestQuota', 'DeprecatedStorageQuota');
      const all = Math.floor(N.storageUse()[0] * 0.6);
      if (typeof done === 'function') global.setTimeout(done, 0, Math.min(Number(bytes) || 0, all));
    }
  }
  out.quota = new DeprecatedStorageQuota(SECRET);
}

// ---- what the browser is --------------------------------------------------

const version = /Rustium\/([\d.]+)/.exec(N.userAgent())?.[1] ?? '1';
const BRANDS = Object.freeze([{ brand: 'Rustium', version: version.split('.')[0] }, { brand: 'Not(A:Brand', version: '99' }].map(Object.freeze));
class NavigatorUAData {
  constructor(key = 0) { secret(key); }
  get brands() { return BRANDS; } get mobile() { return false; } get platform() { return 'Windows'; }
  async getHighEntropyValues(hints) {
    need(arguments, 1, 'getHighEntropyValues', 'NavigatorUAData');
    const l = sequence(hints).map(String), r = { brands: BRANDS, mobile: false, platform: 'Windows' };
    const all = { architecture: 'x86', bitness: '64', formFactors: ['Desktop'], fullVersionList: BRANDS.map((b) => ({ brand: b.brand, version: b.brand === 'Rustium' ? version : '99.0.0.0' })), model: '', platformVersion: '10.0.0', uaFullVersion: version, wow64: false };
    if (N.allows('ch-ua-high-entropy-values')) for (const k of Object.keys(all)) if (l.includes(k)) r[k] = all[k];
    return r;
  }
  toJSON() { return { brands: BRANDS, mobile: false, platform: 'Windows' }; }
}
expose('NavigatorUAData', NavigatorUAData);
out.userAgentData = guard(NavigatorUAData);

// ---- cookies (https://cookiestore.spec.whatwg.org/) -----------------------

const cookieUrl = () => N.pageUrl();
const cookieList = () => { const l = N.cookieList(), r = []; for (let i = 0; i < l.length; i += 2) r.push({ name: l[i], value: l[i + 1] }); return r; };
const denied = (how) => { if (origin() === 'null') throw error('SecurityError', `${how}: Access to the CookieStore API is denied in this context.`); };
const trim = (s) => s.replace(/^[\t ]+|[\t ]+$/g, '');
/** What `get` and `getAll` look for. */
function wanted(a, how, method) {
  let name, url;
  if (typeof a === 'object' && a !== null) {
    const o = dictionary(a, 'CookieStoreGetOptions');
    if (o.name !== undefined) name = trim(usv(`${o.name}`));
    if (o.url !== undefined) url = usv(`${o.url}`);
    if (name === undefined && url === undefined && method === 'get') throw new TypeError(`${how}: CookieStoreGetOptions must not be empty`);
  } else if (a !== undefined) name = trim(usv(`${a}`));
  if (url !== undefined) {
    const p = N.url(url, N.baseUrl()), here = pageParts();
    if (!p) throw new TypeError(`${how}: Invalid URL.`);
    if (isPage ? p[0].split('#')[0] !== here[0].split('#')[0] : p[1] !== here[1]) throw new TypeError(`${how}: URL must match the document URL`);
  }
  return (c) => name === undefined || c.name === name;
}
/** Writes a cookie, or takes one away. */
function writeCookie(o, how, gone) {
  let name = usv(`${o.name}`), value = gone ? '' : usv(`${o.value}`);
  const { domain, path = '/', sameSite = 'strict', expires, partitioned, maxAge } = o;
  const wrong = (s) => new TypeError(`${how}: ${s}`);
  if (/[;\x00-\x08\x0a-\x1f\x7f]/.test(name) || /[;\x00-\x08\x0a-\x1f\x7f]/.test(value)) throw wrong('Cookie name and value must not contain control characters or ";"');
  if (name.includes('=')) throw wrong("Cookie name cannot contain '='");
  name = trim(name); value = trim(value);
  if (!name && !gone) { if (value.includes('=')) throw wrong("Cookie value cannot contain '=' if the name is empty"); if (!value) throw wrong('Cookie with an empty name must have a value'); if (/^__(host|secure|http|host-http)-/i.test(value)) throw wrong('Cookie value cannot start with a reserved prefix'); }
  if (/^__(http-|host-http-)/i.test(name)) throw wrong("Cookies with the '__Http-' prefix cannot be set by scripts");
  const size = (s) => N.encode(s).byteLength;
  if (size(name) + size(value) > 4096) throw wrong('Cookie name and value are too large');
  // Without a name it is the value that stands alone.
  let s = name ? `${name}=${value}` : value || 'x';
  const u = pageParts();
  if (domain !== undefined && domain !== null) {
    const d = usv(`${domain}`);
    if (d[0] === '.') throw wrong('Cookie domain cannot start with "."');
    if (/^__host-/i.test(name)) throw wrong("Cookies with the '__Host-' prefix cannot have a domain");
    const p = d ? N.url(`https://${d}/`) : null;
    if (d && (!p || p[6] !== d.toLowerCase() && p[6] !== d) || p && u[6] !== p[6] && !u[6].endsWith(`.${p[6]}`) || p && !N.mayOwnCookies(p[6]) && u[6] !== p[6]) throw wrong('Cookie domain must domain-match current host');
    if (size(d) > 1024) throw wrong('Cookie domain is too long');
    if (d) s += `; Domain=${d}`;
  }
  let p = usv(`${path}`);
  if (p === '') { p = N.firstPath(); p = p.slice(0, p.lastIndexOf('/')) || '/'; }
  if (p[0] !== '/' && path !== '') throw wrong('Cookie path must start with "/"');
  if (/[;\x00-\x08\x0a-\x1f\x7f]/.test(p)) throw wrong('Cookie path must not contain control characters or ";"');
  if (size(p) > 1024) throw wrong('Cookie path is too long');
  if (/^__host-/i.test(name) && p !== '/') throw wrong("Cookies with the '__Host-' prefix cannot have a non-'/' path");
  s += `; Path=${p}`;
  if (gone) s += '; Expires=Thu, 01 Jan 1970 00:00:01 GMT';
  else if (maxAge !== undefined && maxAge !== null) { if (expires !== undefined && expires !== null) throw wrong("Cannot set both 'expires' and 'maxAge'"); s += `; Max-Age=${Math.trunc(Number(maxAge))}`; }
  else if (expires !== undefined && expires !== null) s += `; Expires=${new T.Date(Math.min(Math.max(Number(expires), -62135596800000), 253402300799000)).toUTCString()}`;
  if (u[2] === 'https:' || u[2] === 'wss:') s += '; Secure';
  if (!['strict', 'lax', 'none'].includes(sameSite)) throw wrong(`Failed to read the 'sameSite' property from 'CookieInit': The provided value '${sameSite}' is not a valid enum value of type CookieSameSite.`);
  s += `; SameSite=${sameSite}`;
  if (partitioned) s += '; Partitioned';
  if (!N.writeCookie(s) && !gone) throw wrong('An unknown error occurred while writing the cookie.');
}
class CookieStore extends EventTarget {
  constructor(key = 0) { secret(key); super(); }
  async get(name) {
    const how = "Failed to execute 'get' on 'CookieStore'";
    if (!arguments.length) throw new TypeError(`${how}: CookieStoreGetOptions must not be empty`);
    denied(how);
    const f = wanted(name, how, 'get'), l = cookieList();
    await later();
    return l.find(f) ?? null;
  }
  async getAll(name) { const how = "Failed to execute 'getAll' on 'CookieStore'"; denied(how); const f = wanted(name, how, 'getAll'), l = cookieList(); await later(); return l.filter(f); }
  async set(name, value) {
    const how = "Failed to execute 'set' on 'CookieStore'";
    need(arguments, 1, 'set', 'CookieStore');
    denied(how);
    let o;
    if (arguments.length >= 2) o = { name, value };
    else { o = dictionary(name, 'CookieInit'); for (const k of ['name', 'value']) if (o[k] === undefined) throw new TypeError(`${how}: Failed to read the '${k}' property from 'CookieInit': Required member is undefined.`); }
    writeCookie(o, how, false);
    await later();
  }
  async delete(name) {
    const how = "Failed to execute 'delete' on 'CookieStore'";
    need(arguments, 1, 'delete', 'CookieStore');
    denied(how);
    let o = { name };
    if (typeof name === 'object' && name !== null) { const d = dictionary(name, 'CookieStoreDeleteOptions'); if (d.name === undefined) throw new TypeError(`${how}: Failed to read the 'name' property from 'CookieStoreDeleteOptions': Required member is undefined.`); o = { name: d.name, domain: d.domain, path: d.path }; }
    writeCookie(o, how, true);
    await later();
  }
}
const later = () => new Promise((f) => setTimeout(f));
if (isPage) {
  N.handlers(CookieStore.prototype, ['change']);
  class CookieChangeEvent extends Event {
    #c; #d;
    constructor(type, init = undefined) {
      need(arguments, 1, null, 'CookieChangeEvent');
      super(type, init);
      const { changed = [], deleted = [] } = dictionary(init, 'CookieChangeEventInit'), items = (l) => Object.freeze(sequence(l).map((c) => { const { name, value } = dictionary(c, 'CookieListItem'); return { ...(name === undefined ? {} : { name: usv(`${name}`) }), ...(value === undefined ? {} : { value: usv(`${value}`) }) }; }));
      this.#c = items(changed); this.#d = items(deleted);
    }
    get changed() { return this.#c; } get deleted() { return this.#d; }
  }
  expose('CookieChangeEvent', CookieChangeEvent);
  // The jar tells of each change while somebody may be listening.
  const id = ++lockId;
  captureSinks.set(id, () => {
    const l = N.cookieNews();
    for (let i = 0; i < l.length; i += 2) N.fire(out.cookieStore, new CookieChangeEvent('change', l[i + 1] === null ? { deleted: [{ name: l[i] }] } : { changed: [{ name: l[i], value: l[i + 1] }] }));
  });
  N.cookieWatch(id);
}
expose('CookieStore', CookieStore);
out.cookieStore = guard(CookieStore, { get: 0, getAll: 0, set: 1 });
return out;
})
