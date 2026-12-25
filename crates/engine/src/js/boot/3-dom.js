// ---- members of documents ------------------------------------------------

/** Like `extend`, but keeps what is already there. */
function fill(cls, members) {
  const o = {};
  const documents = cls === global.Document;
  for (const k of Reflect.ownKeys(members)) {
    const d = documents && Object.getOwnPropertyDescriptor(members, k);
    // Attributes of documents work with nothing else.
    for (const w of d && typeof k === 'string' ? ['get', 'set'] : []) {
      const f = d[w];
      const check = (o) => { if (N.nodeKind(o) !== 9) throw new TypeError('Illegal invocation'); };
      const g = w === 'get' ? { f() { check(this); return f.call(this); } } : { f(v) { check(this); f.call(this, v); } };
      if (f) d[w] = Object.defineProperty(g.f, 'name', { value: `${w} ${k}`, configurable: true });
    }
    if (d) Object.defineProperty(members, k, d);
  }
  for (const k of Reflect.ownKeys(members)) if (!has(cls.prototype, k)) Object.defineProperty(o, k, Object.getOwnPropertyDescriptor(members, k));
  return extend(cls.prototype, o);
}
const isPage = (d) => d === document;
const cls = (name) => global[name];

const caretPlaces = new WeakMap();
const caretOf = (o) => { const p = caretPlaces.get(o); if (!p) throw new TypeError('Illegal invocation'); return p; };
/** A place in a text that text can be put in, from a point. */
class CaretPosition {
  constructor(key = 0) { secret(key); }
  get offsetNode() { return caretOf(this)[0]; }
  get offset() { return caretOf(this)[1]; }
  getClientRect() {
    const [n, at] = caretOf(this);
    const r = document.createRange();
    if (N.nodeKind(n) !== 3) return n.getBoundingClientRect();
    r.setStart(n, Math.min(at, n.length));
    return r.getClientRects()[0] ?? null;
  }
}
expose('CaretPosition', CaretPosition);
function caretAt(doc, x, y, shadows) {
  if (!isPage(doc)) return null;
  let p = N.caretAt(x, y);
  for (;;) {
    const root = p?.[0].getRootNode();
    if (!root?.host || shadows.includes(root)) return p;
    p = [root.host.parentNode, [...root.host.parentNode.childNodes].indexOf(root.host)];
  }
}
fill(Document, {
  get location() { return isPage(this) ? location : null; },
  set location(v) { if (isPage(this)) location.href = v; },
  get defaultView() { return isPage(this) && N.isActive() ? win : null; },
  get cookie() { return isPage(this) ? N.cookie() : ''; },
  set cookie(v) { if (isPage(this)) N.setCookie(`${v}`); },
  get readyState() { return isPage(this) ? N.readyState() : 'complete'; },
  get currentScript() { return isPage(this) ? N.currentScript() : null; },
  get referrer() { return isPage(this) ? N.referrer() : ''; },
  get URL() { return isPage(this) ? N.pageUrl() : N.documentUrl(this) ?? 'about:blank'; },
  get documentURI() { return this.URL; },
  get domain() { return N.domain(); },
  set domain(v) { v = `${v}`; if (!isPage(this)) throw error('SecurityError', "Failed to set the 'domain' property on 'Document': Assignment is forbidden for documents without a browsing context."); N.setDomain(v); },
  get lastModified() {
    const d = new Date(), two = (n) => `${n}`.padStart(2, '0');
    return `${two(d.getMonth() + 1)}/${two(d.getDate())}/${d.getFullYear()} ${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
  },
  get activeElement() { return isPage(this) ? N.activeElement() : this.body ?? this.documentElement; },
  hasFocus() { return isPage(this); },
  get visibilityState() { return isPage(this) && !N.isHidden() ? 'visible' : 'hidden'; },
  get hidden() { return !isPage(this) || N.isHidden(); },
  get webkitVisibilityState() { return this.visibilityState; }, get webkitHidden() { return this.hidden; },
  get prerendering() { return false; }, get wasDiscarded() { return false; },
  write(...a) { N.write(this, writtenText(a, 'write')); },
  writeln(...a) { N.write(this, `${writtenText(a, 'writeln')}\n`); },
  open(...a) {
    if (a.length > 2) {
      if (!isPage(this)) throw error('InvalidAccessError', "Failed to execute 'open' on 'Document': The document has no window associated.");
      return global.open(...a);
    }
    N.openDocument(this);
    return this;
  },
  close() { N.closeDocument(this); },
  get fonts() { return isPage(this) ? fonts : null; },
  caretPositionFromPoint(x, y, options = undefined) {
    if (!(this instanceof global.Document)) throw new TypeError('Illegal invocation');
    need(arguments, 2, 'caretPositionFromPoint', 'Document');
    const p = caretAt(this, x, y, sequence(options?.shadowRoots ?? []));
    if (!p) return null;
    const o = new CaretPosition(SECRET);
    caretPlaces.set(o, p);
    return o;
  },
  caretRangeFromPoint(x = 0, y = 0) {
    const p = caretAt(this, x, y, []);
    if (!p) return null;
    const r = this.createRange();
    r.setStart(p[0], Math.min(p[1], N.nodeKind(p[0]) === 3 ? p[0].length : p[0].childNodes.length));
    return r;
  },
  get scrollingElement() {
    if (this.compatMode !== 'BackCompat') return this.documentElement;
    // A body that scrolls by itself does not stand for the page.
    const b = this.body, clips = (n, still) => { const s = this.defaultView?.getComputedStyle(n); return s && !still.includes(s.overflowX) && !still.includes(s.overflowY) && s.display !== 'none'; };
    return b && this.defaultView && clips(b, ['visible', 'clip']) && clips(this.documentElement, ['visible']) ? null : b;
  },
  get designMode() { return 'off'; }, set designMode(v) {},
  get dir() { return this.documentElement?.dir ?? ''; }, set dir(v) { if (this.documentElement) this.documentElement.dir = v; },
  get fullscreenElement() { return fullscreenIn(this); }, get fullscreenEnabled() { return isPage(this) && N.mayFullscreen(); }, get fullscreen() { return isPage(this) && full.length > 0; },
  set fullscreenElement(v) {}, set fullscreenEnabled(v) {}, set fullscreen(v) {},
  exitFullscreen() { return isPage(this) ? exitFullscreen() : Promise.reject(new TypeError('Document not active')); },
  get webkitFullscreenElement() { return this.fullscreenElement; }, get webkitFullscreenEnabled() { return this.fullscreenEnabled; }, get webkitCurrentFullScreenElement() { return this.fullscreenElement; }, get webkitIsFullScreen() { return this.fullscreen; },
  webkitExitFullscreen() { this.exitFullscreen().catch(() => {}); }, webkitCancelFullScreen() { this.exitFullscreen().catch(() => {}); },
  get pictureInPictureElement() { return null; }, get pictureInPictureEnabled() { return false; }, get pointerLockElement() { return null; },
  exitPointerLock() {},
  get featurePolicy() { return { allowsFeature: () => true, features: () => [], allowedFeatures: () => [], getAllowlistForFeature: () => [] }; },
  queryCommandSupported(c) { return has(COMMANDS, `${c}`.toLowerCase()); },
  queryCommandEnabled(c) { return has(COMMANDS, `${c}`.toLowerCase()) && selectionHost() !== null; },
  queryCommandState() { return false; }, queryCommandValue() { return ''; }, queryCommandIndeterm() { return false; },
  execCommand(command, ui = false, value = '') {
    command = `${command}`.toLowerCase();
    if (command === 'inserthtml') value = trustedText('TrustedHTML', value, 'Document execCommand');
    if (command === 'copy' || command === 'cut') {
      const t = selected();
      const e = new global.ClipboardEvent('copy', { bubbles: true, cancelable: true });
      if (N.fire(N.activeElement() ?? document, e) && t) N.copy(t);
      if (command === 'cut' && t) edit('deleteByCut', '');
      return t !== '' || e.defaultPrevented;
    }
    if (!has(COMMANDS, command)) return false;
    return COMMANDS[command](`${value}`) !== false;
  },
  hasStorageAccess() { return Promise.resolve(true); }, requestStorageAccess() { return Promise.resolve(); },
  startViewTransition(f) {
    const update = new Promise((ok, no) => queueMicrotask(async () => { try { ok(await (callable(f) ? f : f?.update)?.()); } catch (e) { no(e); } }));
    const done = update.then(() => {});
    return { updateCallbackDone: update, ready: done, finished: done, skipTransition() {} };
  },
  evaluate(expression, context, resolver, type = 0, result = null) { return evaluateXPath(`${expression}`, context ?? this, resolver, type); },
  createExpression(expression, resolver) { return { evaluate: (context, type = 0) => evaluateXPath(`${expression}`, context, resolver, type) }; },
  createNSResolver(n) { return n; },
  clear() {}, captureEvents() {}, releaseEvents() {},
});
const fonts = pageFonts = new FontFaceSet(SECRET);
{
  // Every document has its own, but with the same functions.
  const at = { ...Object.getOwnPropertyDescriptor(Document.prototype, 'location'), enumerable: true, configurable: false };
  delete Document.prototype.location;
  // Those without a window have none.
  Object.defineProperty(Document.prototype, 'location', { get() { return null; }, set(v) {}, enumerable: true, configurable: true });
  Object.defineProperty(document, 'location', at);
}
fill(ShadowRoot, {
  get activeElement() { return N.activeIn(this); },
  get fullscreenElement() { return fullscreenIn(this); }, set fullscreenElement(v) {}, get pointerLockElement() { return null; }, get pictureInPictureElement() { return null; },
  getAnimations() { return []; },
});

// ---- validation of forms -------------------------------------------------

const custom = new WeakMap();
const isInput = (e) => e instanceof cls('HTMLInputElement');
const DAY = 86400000;
/** Values of date and time fields as numbers. */
const FORMATS = {
  number: { read: (s) => /^-?(\d+(\.\d+)?|\.\d+)([eE][-+]?\d+)?$/.test(s) ? Number(s) : NaN, write: (n) => `${n}`, step: 1, scale: 1 },
  range: { read: (s) => FORMATS.number.read(s), write: (n) => `${n}`, step: 1, scale: 1 },
  date: { read: (s) => { const m = /^(\d{4,})-(\d\d)-(\d\d)$/.exec(s); if (!m) return NaN; const d = Date.UTC(m[1], m[2] - 1, m[3]); return new Date(d).getUTCDate() === +m[3] && +m[2] <= 12 && +m[2] >= 1 ? d : NaN; }, write: (n) => new Date(n).toISOString().slice(0, 10), step: 1, scale: DAY },
  month: { read: (s) => { const m = /^(\d{4,})-(\d\d)$/.exec(s); return m && +m[2] >= 1 && +m[2] <= 12 ? (m[1] - 1970) * 12 + (m[2] - 1) : NaN; }, write: (n) => `${`${1970 + Math.floor(n / 12)}`.padStart(4, '0')}-${`${(n % 12 + 12) % 12 + 1}`.padStart(2, '0')}`, step: 1, scale: 1 },
  week: {
    read: (s) => { const m = /^(\d{4,})-W(\d\d)$/.exec(s); if (!m || +m[2] < 1 || +m[2] > 53) return NaN; const j = Date.UTC(m[1], 0, 4); return j - ((new Date(j).getUTCDay() + 6) % 7) * DAY + (m[2] - 1) * 7 * DAY; },
    write: (n) => { const t = new Date(n + 3 * DAY), y = t.getUTCFullYear(); return `${`${y}`.padStart(4, '0')}-W${`${Math.floor((t - Date.UTC(y, 0, 1)) / (7 * DAY)) + 1}`.padStart(2, '0')}`; }, step: 1, scale: 7 * DAY, base: -259200000,
  },
  time: { read: (s) => { const m = /^(\d\d):(\d\d)(?::(\d\d)(\.\d{1,3})?)?$/.exec(s); return m && m[1] < 24 && m[2] < 60 && (m[3] ?? 0) < 60 ? ((+m[1] * 60 + +m[2]) * 60 + +(m[3] ?? 0)) * 1000 + Math.round(+(m[4] ?? 0) * 1000) : NaN; }, write: (n) => { const s = new Date((n % DAY + DAY) % DAY).toISOString().slice(11, 23); return s.endsWith(':00.000') ? s.slice(0, 5) : s.replace(/\.?0+$/, (z) => z.startsWith('.') ? '' : z); }, step: 60, scale: 1000 },
  'datetime-local': { read: (s) => { const m = /^(\d{4,}-\d\d-\d\d)[T ](\d\d:\d\d.*)$/.exec(s); return m ? FORMATS.date.read(m[1]) + FORMATS.time.read(m[2]) : NaN; }, write: (n) => `${FORMATS.date.write(n)}T${FORMATS.time.write(n)}`, step: 60, scale: 1000 },
};
const limits = (e, f) => {
  const get = (n) => e.hasAttribute(n) ? f.read(e.getAttribute(n)) : NaN;
  let min = get('min'), max = get('max');
  if (e.type === 'range') { if (min !== min) min = 0; if (max !== max) max = 100; }
  const s = e.getAttribute('step');
  const any = s?.toLowerCase() === 'any';
  const step = any ? NaN : (Number(s) > 0 ? Number(s) : f.step) * f.scale;
  const v = e.hasAttribute('value') ? f.read(e.getAttribute('value')) : NaN;
  const own = get('min');
  return { min, max, step, base: own === own ? own : v === v ? v : f.base ?? 0 };
};
const near = (x, step) => { const r = Math.abs(x / step - Math.round(x / step)); return r < 1e-9 * Math.max(1, Math.abs(x / step)) || r * step < 1e-10; };
const REASONS = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
// Flags of elements, as in `validity.rs`.
const EDITED = 1 << 16, USED = 1 << 17, MESSAGE = 1 << 18, ASSOCIATED = 1 << 19, REASON = 20;
const setFlag = (e, flag, on = true) => N.setFlags(e, flag, on ? flag : 0);
/** The reasons why the value of a control is not acceptable. */
const problems = (e) => { const p = N.problems(e); return Object.fromEntries(REASONS.map((k, i) => [k, !!(p >> i & 1)])); };
const validityOf = new WeakMap();
class ValidityState {
  constructor(key = 0, e) { secret(key); validityOf.set(this, e); }
  get valid() { return !N.problems(validityOf.get(this)); }
}
for (const k of REASONS)
  Object.defineProperty(ValidityState.prototype, k, { get: { get [k]() { return problems(validityOf.get(this))[k]; } }.__lookupGetter__(k), enumerable: true, configurable: true });
expose('ValidityState', ValidityState);
const barred = (e) => N.isBarred(e);
const say = (e) => {
  const c = custom.get(e);
  if (c?.message) return c.message;
  const p = problems(e), type = e.type;
  if (p.valueMissing) return type === 'checkbox' ? 'Please check this box if you want to proceed.' : type === 'radio' ? 'Please select one of these options.' : type === 'file' ? 'Please select a file.' : e.localName === 'select' ? 'Please select an item in the list.' : 'Please fill out this field.';
  if (p.typeMismatch) return type === 'email' ? e.value.includes('@') ? 'Please enter a valid email address.' : `Please include an '@' in the email address. '${e.value}' is missing an '@'.` : 'Please enter a URL.';
  if (p.patternMismatch) return 'Please match the requested format.';
  if (p.tooLong) return `Please shorten this text to ${e.maxLength} characters or less (you are currently using ${e.value.length} characters).`;
  if (p.tooShort) return `Please lengthen this text to ${e.minLength} characters or more (you are currently using ${e.value.length} characters).`;
  if (p.rangeUnderflow) return `Value must be greater than or equal to ${e.min}.`;
  if (p.rangeOverflow) return `Value must be less than or equal to ${e.max}.`;
  if (p.stepMismatch) return 'Please enter a valid value.';
  return '';
};
const validities = new WeakMap();
const isValid = (e) => barred(e) || new ValidityState(SECRET, e).valid;
const validation = {
  get willValidate() { return !barred(this); },
  get validity() { let v = validities.get(this); if (!v) validities.set(this, v = new ValidityState(SECRET, this)); return v; },
  get validationMessage() { return barred(this) ? '' : say(this); },
  checkValidity() { return isValid(this) || (N.fire(this, 'invalid', false, true), false); },
  reportValidity() {
    if (isValid(this)) return true;
    if (N.fire(this, 'invalid', false, true)) complain(this);
    return false;
  },
  setCustomValidity(message) { need(arguments, 1, 'setCustomValidity', this.constructor.name); message = `${message}`; custom.set(this, { message }); setFlag(this, MESSAGE, message !== ''); },
};
function complain(e) { e.focus(); N.log('info', say(e)); }
for (const n of ['Input', 'Select', 'TextArea', 'Button', 'Output', 'FieldSet', 'Object']) fill(cls(`HTML${n}Element`), validation);
document.addEventListener('input', (e) => { if (e.isTrusted) setFlag(e.composedPath()[0], EDITED); }, true);
document.addEventListener('change', (e) => { if (e.isTrusted) setFlag(e.composedPath()[0], USED); }, true);
const LISTED = new Set(['input', 'select', 'textarea', 'button']);
const invalidIn = (form) => {
  const bad = [];
  for (const e of [...form.elements]) if ((LISTED.has(e.localName) || custom.has(e)) && !isValid(e) && N.fire(e, 'invalid', false, true)) bad.push(e); else if (LISTED.has(e.localName) && !isValid(e)) bad.quiet = true;
  return bad;
};
const checkForm = (form, tell) => { const bad = invalidIn(form); if (tell && bad.length) complain(bad[0]); return !bad.length && !bad.quiet; };
fill(cls('HTMLFormElement'), { checkValidity() { return checkForm(this, false); }, reportValidity() { return checkForm(this, true); } });
register('validateForm', (form) => { for (const e of [...form.elements]) setFlag(e, USED); return checkForm(form, true); });
document.addEventListener('reset', (e) => { const f = e.target; if (f instanceof cls('HTMLFormElement')) queueMicrotask(() => { if (!e.defaultPrevented) for (const c of [...f.elements]) setFlag(c, EDITED | USED, false); }); }, true);

const format = (e) => FORMATS[e.type];
function stepBy(e, n, name) {
  const f = format(e);
  const { min, max, step, base } = f ? limits(e, f) : {};
  if (!f || step !== step) throw error('InvalidStateError', `Failed to execute '${name}' on 'HTMLInputElement': This form element ${f ? 'does not have an allowed value step' : 'is not steppable'}.`);
  if (min > max) return;
  let v = f.read(e.value);
  if (v !== v) v = 0;
  const before = v;
  if (!near(v - base, step)) v = base + (n < 0 ? Math.ceil((v - base) / step) : Math.floor((v - base) / step)) * step;
  v += n * step;
  if (v < min) v = base + Math.ceil((min - base) / step) * step;
  if (v > max) v = base + Math.floor((max - base) / step) * step;
  if (n > 0 && v < before || n < 0 && v > before) return;
  e.value = f.write(Number(v.toPrecision(15)));
}
fill(cls('HTMLInputElement'), {
  get valueAsNumber() { return format(this)?.read(this.value) ?? NaN; },
  set valueAsNumber(n) {
    n = Number(n); const f = format(this);
    if (n === Infinity || n === -Infinity) throw new TypeError("Failed to set the 'valueAsNumber' property on 'HTMLInputElement': The value provided is infinite.");
    if (!f) throw error('InvalidStateError', "Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.");
    this.value = Math.abs(n) <= (f.scale === 1 && this.type !== 'month' ? Infinity : 8.64e15) ? f.write(n) : '';
  },
  get valueAsDate() {
    if (!['date', 'month', 'week', 'time'].includes(this.type)) return null;
    const n = this.valueAsNumber;
    return n !== n ? null : new Date(this.type === 'month' ? Date.UTC(1970, n, 1) : n);
  },
  set valueAsDate(d) {
    if (d === undefined) d = null;
    if (d !== null && Object.prototype.toString.call(d) !== '[object Date]') throw new TypeError("Failed to set the 'valueAsDate' property on 'HTMLInputElement': The provided value is not a Date.");
    if (!['date', 'month', 'week', 'time'].includes(this.type)) throw error('InvalidStateError', "Failed to set the 'valueAsDate' property on 'HTMLInputElement': This input element does not support Date values.");
    if (d === null || +d !== +d) { this.value = ''; return; }
    this.value = FORMATS[this.type].write(this.type === 'month' ? (d.getUTCFullYear() - 1970) * 12 + d.getUTCMonth() : +d);
  },
  stepUp(n = 1) { stepBy(this, n | 0, 'stepUp'); }, stepDown(n = 1) { stepBy(this, -(n | 0), 'stepDown'); },
  showPicker() {
    const type = this.type;
    if (N.isDisabled(this) || this.readOnly && /^(date|month|week|time|datetime-local|text|search|url|tel|email|password|number)$/.test(type)) throw error('InvalidStateError', "Failed to execute 'showPicker' on 'HTMLInputElement': showPicker() cannot be used on immutable controls.");
    allowPicker(this, type !== 'file' && type !== 'color');
    if (type === 'file' || type === 'color') filesPart().pickFor(this);
  },
  get files() { return this.type === 'file' ? chosen(this) : null; }, set files(v) { if (this.type === 'file' && v instanceof FileList) setFiles(this, v); },
});
function allowPicker(e, sameOnly) {
  const name = e.constructor.name;
  if (sameOnly && [...location.ancestorOrigins].some(o => o !== self.origin)) throw error('SecurityError', `Failed to execute 'showPicker' on '${name}': showPicker() called from cross-origin iframe.`);
  if (N.activation() !== 2) throw error('NotAllowedError', `Failed to execute 'showPicker' on '${name}': showPicker() requires a user gesture.`);
  N.useActivation();
}
fill(cls('HTMLSelectElement'), {
  showPicker() {
    if (N.isDisabled(this)) throw error('InvalidStateError', "Failed to execute 'showPicker' on 'HTMLSelectElement': showPicker() cannot be used on immutable controls.");
    allowPicker(this, true);
    if (!N.isShown(this)) throw error('NotSupportedError', "Failed to execute 'showPicker' on 'HTMLSelectElement': showPicker() requires the select is rendered as a drop-down box.");
    if (!this.multiple && this.size <= 1) N.openSelect(this);
  },
});

/** What `autocomplete` says, with its words checked (§4.10.18.7.2). */
const CONTACT = new Set('tel tel-country-code tel-national tel-area-code tel-local tel-local-prefix tel-local-suffix tel-extension email impp'.split(' '));
const FIELDS = new Set('name honorific-prefix given-name additional-name family-name honorific-suffix nickname username new-password current-password one-time-code organization-title organization street-address address-line1 address-line2 address-line3 address-level4 address-level3 address-level2 address-level1 country country-name postal-code cc-name cc-given-name cc-additional-name cc-family-name cc-number cc-exp cc-exp-month cc-exp-year cc-csc cc-type transaction-currency transaction-amount language bday bday-day bday-month bday-year sex url photo'.split(' '));
function autofill(e) {
  const l = (e.getAttribute('autocomplete') ?? '').toLowerCase().split(/[ \t\n\f\r]+/).filter(Boolean);
  if (!l.length) return '';
  const said = l.join(' ');
  if (l[0] === 'on' || l[0] === 'off') return l.length === 1 && !(isInput(e) && e.type === 'hidden') ? l[0] : '';
  let last = l.pop();
  if (last === 'webauthn') { if (!l.length) return said; last = l.pop(); }
  if (CONTACT.has(last)) { if (/^(home|work|mobile|fax|pager)$/.test(l.at(-1))) l.pop(); } else if (!FIELDS.has(last)) return '';
  if (/^(shipping|billing)$/.test(l.at(-1))) l.pop();
  if (l.at(-1)?.startsWith('section-')) l.pop();
  return l.length ? '' : said;
}
for (const n of ['Input', 'Select', 'TextArea']) extend(cls(`HTML${n}Element`).prototype, { get autocomplete() { return autofill(this); }, set autocomplete(v) { this.setAttribute('autocomplete', v); } });
{
  const read = (e, k, other) => { const m = /^[ \t\n\f\r]*([-+]?(?:\d+(?:\.\d+)?|\.\d+)(?:e[-+]?\d+)?)/i.exec(e.getAttribute(k) ?? ''); return m ? Number(m[1]) : other; };
  const within = (v, lo, hi) => Math.min(Math.max(v, lo), hi);
  const proto = cls('HTMLMeterElement').prototype;
  const parts = {
    min: (e) => read(e, 'min', 0), max: (e) => Math.max(read(e, 'max', 1), e.min), value: (e) => within(read(e, 'value', 0), e.min, e.max),
    low: (e) => within(read(e, 'low', e.min), e.min, e.max), high: (e) => within(read(e, 'high', e.max), e.low, e.max), optimum: (e) => within(read(e, 'optimum', (e.min + e.max) / 2), e.min, e.max),
  };
  for (const [k, f] of Object.entries(parts)) { const d = Object.getOwnPropertyDescriptor(proto, k); d.get = { get [k]() { return f(this); } }.__lookupGetter__(k); Object.defineProperty(proto, k, d); }
  const bar = cls('HTMLProgressElement').prototype, most = Object.getOwnPropertyDescriptor(bar, 'max').set;
  extend(bar, {
    get max() { const m = read(this, 'max', 1); return m > 0 ? m : 1; }, set max(v) { v = Number(v); if (v > 0 || v !== v) most.call(this, v); },
    get value() { return within(read(this, 'value', 0), 0, this.max); },
    set value(v) { v = Number(v); if (!isFinite(v)) throw new TypeError("Failed to set the 'value' property on 'HTMLProgressElement': The provided double value is non-finite."); this.setAttribute('value', `${v}`); },
  });
}

// ---- drag and drop -------------------------------------------------------

const draggedItem = new WeakMap(), draggedList = new WeakMap(), dragged = new WeakMap();
class DataTransferItem {
  constructor(key = 0, item) { secret(key); draggedItem.set(this, item); }
  get kind() { return draggedItem.get(this).gone ? '' : draggedItem.get(this).file ? 'file' : 'string'; }
  get type() { return draggedItem.get(this).gone ? '' : draggedItem.get(this).type; }
  getAsString(f) { const i = draggedItem.get(this); if (callable(f) && !i.file && !i.gone) global.setTimeout(() => f(i.text), 0); }
  getAsFile() { const i = draggedItem.get(this); return i.gone ? null : i.file ?? null; }
  webkitGetAsEntry() { return null; }
  async getAsFileSystemHandle() { draggedItem.get(this).gone; return null; }
}
expose('DataTransferItem', DataTransferItem);
const itemOf = (i) => i.shown ??= new DataTransferItem(SECRET, i);
class DataTransferItemList {
  constructor(key = 0, list) { secret(key); draggedList.set(this, list); }
  get length() { return draggedList.get(this).length; }
  add(data, type = undefined) {
    need(arguments, 1, 'add', 'DataTransferItemList');
    const l = draggedList.get(this);
    if (data instanceof File) l.push({ file: data, type: data.type });
    else {
      if (type === undefined) throw new TypeError("Failed to execute 'add' on 'DataTransferItemList': parameter 1 is not of type 'File'.");
      type = `${type}`.toLowerCase();
      if (l.some((i) => !i.file && i.type === type)) throw error('NotSupportedError', `Failed to execute 'add' on 'DataTransferItemList': An item already exists for type '${type}'.`);
      l.push({ text: `${data}`, type });
    }
    return itemOf(l.at(-1));
  }
  remove(i) { for (const x of draggedList.get(this).splice(i >>> 0, 1)) x.gone = true; }
  clear() { for (const x of draggedList.get(this).splice(0)) x.gone = true; }
}
const wrapItems = indexed(DataTransferItemList, (l) => draggedList.get(l).map(itemOf));
expose('DataTransferItemList', DataTransferItemList);
const dataType = (t) => { t = `${t}`.toLowerCase(); return t === 'text' ? 'text/plain' : t === 'url' ? 'text/uri-list' : t; };
class DataTransfer {
  #effect = 'none'; #allowed = 'none';
  constructor() { const list = []; dragged.set(this, { list, items: wrapItems(new DataTransferItemList(SECRET, list)), files: null }); }
  get dropEffect() { return this.#effect; } set dropEffect(v) { v = `${v}`; if (/^(none|copy|link|move)$/.test(v)) this.#effect = v; }
  get effectAllowed() { return this.#allowed; } set effectAllowed(v) { v = `${v}`; if (/^(none|copy|copyLink|copyMove|link|linkMove|move|all|uninitialized)$/.test(v)) this.#allowed = v; }
  get items() { return dragged.get(this).items; }
  get types() { const l = dragged.get(this).list, t = l.filter((i) => !i.file).map((i) => i.type); if (l.some((i) => i.file)) t.push('Files'); return Object.freeze(t); }
  get files() {
    const d = dragged.get(this), now = d.list.filter((i) => i.file).map((i) => i.file);
    if (!d.files || d.files.length !== now.length || now.some((f, i) => d.files[i] !== f)) d.files = newFileList(now);
    return d.files;
  }
  setDragImage(image, x, y) { need(arguments, 3, 'setDragImage', 'DataTransfer'); }
  getData(type) {
    need(arguments, 1, 'getData', 'DataTransfer');
    const t = dataType(type), v = dragged.get(this).list.find((i) => !i.file && i.type === t)?.text ?? '';
    return `${type}`.toLowerCase() === 'url' ? v.split(/\r?\n/).find((l) => l && !l.startsWith('#')) ?? '' : v;
  }
  setData(type, data) {
    need(arguments, 2, 'setData', 'DataTransfer');
    const t = dataType(type), l = dragged.get(this).list, i = l.findIndex((x) => !x.file && x.type === t);
    if (i >= 0) l.splice(i, 1);
    l.push({ text: `${data}`, type: t });
  }
  clearData(type = undefined) {
    const l = dragged.get(this).list;
    for (let i = l.length; i--;) if (!l[i].file && (type === undefined || l[i].type === dataType(type))) l.splice(i, 1);
  }
}
expose('DataTransfer', DataTransfer);
const givenData = (init, k) => { const d = init?.[k] ?? null; if (d !== null && !(d instanceof DataTransfer)) throw new TypeError(`Failed to read the '${k}' property: Failed to convert value to 'DataTransfer'.`); return d; };
class ClipboardEvent extends Event {
  #d;
  constructor(type, init = {}) { super(type, init); this.#d = givenData(init, 'clipboardData'); }
  get clipboardData() { return this.#d; }
}
expose('ClipboardEvent', ClipboardEvent);
// Where the pointer comes from and goes to, by their old names.
extend(global.MouseEvent.prototype, {
  get fromElement() { return this.type === 'mouseout' || this.type === 'mouseleave' ? this.target : this.relatedTarget; },
  get toElement() { return this.type === 'mouseout' || this.type === 'mouseleave' ? this.relatedTarget : this.target; },
});
class DragEvent extends global.MouseEvent {
  #d;
  constructor(type, init = {}) { super(type, init); this.#d = givenData(init, 'dataTransfer'); }
  get dataTransfer() { return this.#d; }
}
expose('DragEvent', DragEvent);
const picked = new WeakMap();
const setFiles = (e, l) => { picked.set(e, l); N.setFiles(e, l.length ? `${l[0].name}\n${l.length > 1 ? `${l.length} files` : l[0].name}` : ''); };
function chosen(e) { let l = picked.get(e); if (!l || l.length && !N.hasFiles(e)) picked.set(e, l = newFileList([])); return l; }

// ---- tables --------------------------------------------------------------

const isTag = (e, ...names) => e instanceof HTMLElement && names.includes(e.localName);
const collectionOf = (owner, key, list) => liveList(owner, key, list);
const lists = new WeakMap();
/** A collection whose elements are worked out each time. */
function liveList(owner, key, list) {
  let m = lists.get(owner);
  if (!m) lists.set(owner, m = {});
  return m[key] ??= new Proxy(Object.create(cls('HTMLCollection').prototype), {
    get(t, k) {
      const l = list();
      if (k === 'length') return l.length;
      if (k === 'item') return (i) => l[i >>> 0] ?? null;
      if (k === 'namedItem') return (n) => l.find((e) => e.id === n || e.getAttribute('name') === n) ?? null;
      if (k === Symbol.iterator) return () => l[Symbol.iterator]();
      return typeof k === 'string' && /^\d+$/.test(k) ? l[k] : Reflect.get(t, k, t);
    },
    has(t, k) { return typeof k === 'string' && /^\d+$/.test(k) ? +k < list().length : k in t; },
    ownKeys() { return [...list().keys()].map(String); },
    getOwnPropertyDescriptor(t, k) { const v = typeof k === 'string' && /^\d+$/.test(k) ? list()[k] : undefined; return v && { value: v, enumerable: true, configurable: true }; },
  });
}
const kids = (e, ...names) => [...e.children].filter((c) => isTag(c, ...names));
const make = (e, name) => (e.ownerDocument ?? document).createElement(name);
const badIndex = (name, i, n) => error('IndexSizeError', `Failed to execute '${name}': The provided index (${i}) is ${i < 0 ? 'less than -1' : `greater than the number of rows or cells (${n})`}.`);
const allRows = (t) => [...kids(t, 'thead').flatMap((s) => kids(s, 'tr')), ...kids(t, 'tr', 'tbody').flatMap((s) => s.localName === 'tr' ? [s] : kids(s, 'tr')), ...kids(t, 'tfoot').flatMap((s) => kids(s, 'tr'))];
const section = (name) => ({ get() { return kids(this, name)[0] ?? null; } });
const setSection = (t, name, v, before) => {
  if (v !== null && !isTag(v, name)) throw error('HierarchyRequestError', `Not a ${name} element.`);
  kids(t, name)[0]?.remove();
  if (v) t.insertBefore(v, before(t));
};
const afterCaption = (t) => [...t.children].find((c) => !isTag(c, 'caption', 'colgroup')) ?? null;
fill(cls('HTMLTableElement'), {
  get caption() { return section('caption').get.call(this); }, set caption(v) { setSection(this, 'caption', v, (t) => t.firstChild); },
  get tHead() { return section('thead').get.call(this); }, set tHead(v) { setSection(this, 'thead', v, afterCaption); },
  get tFoot() { return section('tfoot').get.call(this); }, set tFoot(v) { setSection(this, 'tfoot', v, () => null); },
  get tBodies() { return collectionOf(this, 'tBodies', () => kids(this, 'tbody')); },
  get rows() { return collectionOf(this, 'rows', () => allRows(this)); },
  createCaption() { let c = this.caption; if (!c) this.insertBefore(c = make(this, 'caption'), this.firstChild); return c; },
  createTHead() { let c = this.tHead; if (!c) this.insertBefore(c = make(this, 'thead'), afterCaption(this)); return c; },
  createTFoot() { let c = this.tFoot; if (!c) this.append(c = make(this, 'tfoot')); return c; },
  createTBody() { const b = make(this, 'tbody'), last = kids(this, 'tbody').at(-1); this.insertBefore(b, last ? last.nextSibling : null); return b; },
  deleteCaption() { this.caption?.remove(); }, deleteTHead() { this.tHead?.remove(); }, deleteTFoot() { this.tFoot?.remove(); },
  insertRow(i = -1) {
    i |= 0;
    const l = allRows(this), r = make(this, 'tr');
    if (i < -1 || i > l.length) throw badIndex('insertRow', i, l.length);
    if (!l.length) (kids(this, 'tbody').at(-1) ?? this.createTBody()).append(r);
    else if (i === -1 || i === l.length) l.at(-1).parentNode.append(r);
    else l[i].before(r);
    return r;
  },
  deleteRow(i) { i |= 0; const l = allRows(this); if (i < -1 || i >= l.length) throw badIndex('deleteRow', i, l.length); (i === -1 ? l.at(-1) : l[i])?.remove(); },
});
fill(cls('HTMLTableSectionElement'), {
  get rows() { return collectionOf(this, 'rows', () => kids(this, 'tr')); },
  insertRow(i = -1) { i |= 0; const l = kids(this, 'tr'), r = make(this, 'tr'); if (i < -1 || i > l.length) throw badIndex('insertRow', i, l.length); this.insertBefore(r, i === -1 ? null : l[i] ?? null); return r; },
  deleteRow(i) { i |= 0; const l = kids(this, 'tr'); if (i < -1 || i >= l.length) throw badIndex('deleteRow', i, l.length); (i === -1 ? l.at(-1) : l[i])?.remove(); },
});
fill(cls('HTMLTableRowElement'), {
  get cells() { return collectionOf(this, 'cells', () => kids(this, 'td', 'th')); },
  get rowIndex() { const t = this.closest('table'); return t ? allRows(t).indexOf(this) : -1; },
  get sectionRowIndex() { const p = this.parentNode; return isTag(p, 'table', 'thead', 'tbody', 'tfoot') ? kids(p, 'tr').indexOf(this) : -1; },
  insertCell(i = -1) { i |= 0; const l = kids(this, 'td', 'th'), r = make(this, 'td'); if (i < -1 || i > l.length) throw badIndex('insertCell', i, l.length); this.insertBefore(r, i === -1 ? null : l[i] ?? null); return r; },
  deleteCell(i) { i |= 0; const l = kids(this, 'td', 'th'); if (i < -1 || i >= l.length) throw badIndex('deleteCell', i, l.length); (i === -1 ? l.at(-1) : l[i])?.remove(); },
});
fill(cls('HTMLTableCellElement'), { get cellIndex() { return isTag(this.parentNode, 'tr') ? kids(this.parentNode, 'td', 'th').indexOf(this) : -1; } });

fill(HTMLElement, {
  attachInternals() {
    const kind = N.internalsOf(this);
    if (!kind) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to non-custom elements.");
    if (kind === 1) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals is disabled by disabledFeature static field.");
    if (internals.has(this)) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached.");
    const i = new ElementInternals(SECRET, this);
    internals.set(this, i);
    return i;
  },
  get editContext() { return null; },
  get virtualKeyboardPolicy() { const v = (this.getAttribute('virtualkeyboardpolicy') ?? '').toLowerCase(); return v === 'auto' || v === 'manual' ? v : ''; }, set virtualKeyboardPolicy(v) { this.setAttribute('virtualkeyboardpolicy', `${v}`); },
});

const internals = new WeakMap();
class CustomStateSet {
  #s = new Set(); #e;
  constructor(key = 0, e) { secret(key); this.#e = e; }
  #tell() { N.customStates(this.#e, [...this.#s]); }
  get size() { return this.#s.size; }
  add(v) { this.#s.add(`${v}`); this.#tell(); return this; } delete(v) { const had = this.#s.delete(`${v}`); if (had) this.#tell(); return had; } has(v) { return this.#s.has(`${v}`); } clear() { this.#s.clear(); this.#tell(); }
  keys() { return this.#s.keys(); } values() { return this.#s.values(); } entries() { return this.#s.entries(); } forEach(f, self) { this.#s.forEach((x) => Reflect.apply(f, self, [x, x, this])); }
  [Symbol.iterator]() { return this.#s.values(); }
}
expose('CustomStateSet', CustomStateSet);
class ElementInternals {
  #e; #states;
  constructor(key = 0, e) { secret(key); this.#e = e; this.#states = new CustomStateSet(SECRET, e); hosts.set(this, e); }
  #face(what, set) {
    if (!N.isFace(this.#e)) throw error('NotSupportedError', `Failed to ${set ?? `read the '${what}' property from`} 'ElementInternals': The target element is not a form-associated custom element.`);
    return this.#e;
  }
  get shadowRoot() { return N.internalShadow(this.#e); }
  get form() { return N.formOwner(this.#face('form')); }
  get labels() { return N.labelsOf(this.#face('labels')); }
  get states() { return this.#states; }
  get willValidate() { return !barred(this.#face('willValidate')); }
  get validity() { const e = this.#face('validity'); let v = validities.get(e); if (!v) validities.set(e, v = new ValidityState(SECRET, e)); return v; }
  get validationMessage() { const e = this.#face('validationMessage'); return N.problems(e) ? custom.get(e)?.message ?? '' : ''; }
  setFormValue(v) { need(arguments, 1, 'setFormValue', 'ElementInternals'); formValues.set(this.#face('', "execute 'setFormValue' on"), v === null || v === undefined ? null : typeof v === 'object' && (v instanceof FormData || v instanceof File) ? v : `${v}`); }
  setValidity(flags = {}, message = '', anchor = undefined) {
    const e = this.#face('', "execute 'setValidity' on"), any = REASONS.some((k) => flags?.[k]);
    message = `${message}`.replace(/\r\n?/g, '\n');
    if (any && !message) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
    if (anchor !== undefined) {
      if (!(anchor instanceof HTMLElement)) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': parameter 3 is not of type 'HTMLElement'.");
      let up = anchor; while (up && up !== e) up = up.parentNode ?? up.host;
      if (!up) throw error('NotFoundError', "Failed to execute 'setValidity' on 'ElementInternals': The third argument should be a shadow-including descendant of the target element.");
    }
    custom.set(e, { message: any ? message : '' });
    N.setFlags(e, 1023 << REASON, REASONS.reduce((b, k, i) => flags?.[k] ? b | 1 << i : b, 0) << REASON);
  }
  checkValidity() { const e = this.#face('', "execute 'checkValidity' on"); return isValid(e) || (N.fire(e, 'invalid', false, true), false); }
  reportValidity() { const e = this.#face('', "execute 'reportValidity' on"); if (isValid(e)) return true; if (N.fire(e, 'invalid', false, true)) complain(e); return false; }
}
/** The elements of `ElementInternals` objects. */
const hosts = new WeakMap();
const ariaNames = Object.getOwnPropertyNames(Element.prototype).filter((n) => n.startsWith('aria'));
for (const n of ['role', ...ariaNames]) {
  const m = new WeakMap();
  Object.defineProperty(ElementInternals.prototype, n, { ...Object.getOwnPropertyDescriptor({ get [n]() { return m.get(this) ?? null; }, set [n](v) { m.set(this, v === null || v === undefined ? null : `${v}`); } }, n), enumerable: true, configurable: true });
}
// Properties for the elements that ARIA attributes refer to.
const frozenLists = new WeakMap();
const frozenList = (o, n, list) => {
  if (!list) return null;
  let m = frozenLists.get(o); if (!m) frozenLists.set(o, m = new Map());
  const old = m.get(n);
  if (old && old.length === list.length && old.every((e, i) => e === list[i])) return old;
  const l = Object.freeze([...list]); m.set(n, l); return l;
};
for (const [n, attr, many] of [['ariaActiveDescendantElement', 'aria-activedescendant'], ['ariaActionsElements', 'aria-actions', 1], ['ariaControlsElements', 'aria-controls', 1], ['ariaDescribedByElements', 'aria-describedby', 1], ['ariaDetailsElements', 'aria-details', 1],
  ['ariaErrorMessageElements', 'aria-errormessage', 1], ['ariaFlowToElements', 'aria-flowto', 1], ['ariaLabelledByElements', 'aria-labelledby', 1], ['ariaOwnsElements', 'aria-owns', 1]]) {
  const take = (o, v) => {
    if (v === null || v === undefined) return null;
    const bad = () => { throw new TypeError(`Failed to set the '${n}' property on '${o}': ${many ? "Failed to convert value to 'Element'." : "Failed to convert value to 'Element'."}`); };
    if (!many) return v instanceof Element ? [v] : bad();
    if (typeof v !== 'object' && !callable(v)) bad();
    const l = sequence(v); for (const e of l) if (!(e instanceof Element)) bad();
    return l;
  };
  const show = (o, l) => many ? frozenList(o, n, l) : l?.[0] ?? null;
  const put = (proto, d) => Object.defineProperty(proto, n, { ...Object.getOwnPropertyDescriptor(d, n), enumerable: true, configurable: true });
  put(Element.prototype, { get [n]() { return show(this, N.ariaElements(this, attr, !many)); }, set [n](v) { N.setAriaElements(this, attr, take('Element', v)); } });
  const own = new WeakMap();
  put(ElementInternals.prototype, { get [n]() { const e = hosts.get(this); return show(this, own.get(this)?.filter((x) => N.ariaScope(e, x)) ?? null); }, set [n](v) { own.set(this, take('ElementInternals', v)); } });
}
expose('ElementInternals', ElementInternals);
const formValues = new WeakMap();
const formValueOf = (e) => formValues.get(e);

// ---- images and canvases -------------------------------------------------

/** Those who wait for images to be there, for each image. */
const decoding = new WeakMap();
function checkDecoding(e) {
  const l = decoding.get(e);
  if (!l) return;
  const [, state, since] = N.imageState(e, true);
  const done = l.filter((w) => w.turn < since || state !== 1);
  if (done.length < l.length) decoding.set(e, l.filter((w) => !done.includes(w))); else { decoding.delete(e); N.imageState(e, false); }
  for (const w of done) if (w.turn >= since && state === 2) w.ok(); else w.no(error('EncodingError', 'The source image cannot be decoded.'));
}
register('imageDecoded', checkDecoding);
register('imageSoon', (e) => { queueMicrotask(() => N.updateImage(e)); });
fill(cls('HTMLImageElement'), {
  decode() {
    return new Promise((ok, no) => {
      const [turn, state] = N.imageState(this, null);
      queueMicrotask(() => {
        // Pictures take a moment to be decoded.
        if (state === 2 && N.imageState(this, null)[2] <= turn && !this.currentSrc.includes('.svg')) {
          setTimeout(() => {
            const [, now, since] = N.imageState(this, null);
            if (now === 2 && since <= turn) ok(); else no(error('EncodingError', 'The source image cannot be decoded.'));
          });
          return;
        }
        const w = { ok, no, turn };
        const l = decoding.get(this);
        if (l) l.push(w); else decoding.set(this, [w]);
        checkDecoding(this);
      });
    });
  },
  get x() { return Math.round(this.getBoundingClientRect().x); }, get y() { return Math.round(this.getBoundingClientRect().y); },
});
fill(Element, {
  requestFullscreen(options) { return enterFullscreen(this); }, webkitRequestFullscreen() { enterFullscreen(this).catch(() => {}); }, webkitRequestFullScreen() { enterFullscreen(this).catch(() => {}); },
  requestPointerLock() { return Promise.reject(error('NotSupportedError', 'Not supported.')); },
  setPointerCapture() {}, releasePointerCapture() {}, hasPointerCapture() { return false; },
  computedStyleMap() { return computedMap(this); },
});
for (const n of ['HTMLElement', 'SVGElement', 'MathMLElement']) if (cls(n)) fill(cls(n), { get attributeStyleMap() { return declaredMap(this); } });
fill(cls('HTMLScriptElement'), {});
extend(cls('HTMLScriptElement'), { supports(type) { return ['classic', 'module', 'importmap'].includes(`${type}`); } });
for (const [n, tag, set] of [['Image', 'img', (e, [w, h]) => { if (w !== undefined) e.width = w; if (h !== undefined) e.height = h; }],
  ['Audio', 'audio', (e, [src]) => { e.preload = 'auto'; if (src !== undefined) e.src = src; }],
  ['Option', 'option', (e, [text, value, selectedNow, now]) => { if (text !== undefined && text !== '') e.textContent = text; if (value !== undefined) e.value = value; if (selectedNow) e.defaultSelected = true; N.chooseSoftly(e, !!now); }]]) {
  const f = { [n]: function (...a) {
    if (new.target === undefined) throw new TypeError(`Failed to construct '${n}': Please use the 'new' operator, this DOM object constructor cannot be called as a function.`);
    const e = document.createElement(tag); set(e, a); return e;
  } }[n];
  Object.defineProperty(f, 'prototype', { value: cls({ Image: 'HTMLImageElement', Audio: 'HTMLAudioElement', Option: 'HTMLOptionElement' }[n]).prototype, writable: false });
  Object.defineProperty(f, 'length', { value: 0, configurable: true });
  hide(global, n, f);
}

// ---- editing -------------------------------------------------------------

const selection = () => global.getSelection();
const editable = (n) => { for (let e = n?.nodeType === 1 ? n : n?.parentElement; e; e = e.parentElement) { const v = e.getAttribute('contenteditable'); if (v !== null) return v.toLowerCase() === 'false' ? null : e; } return null; };
function selectionHost() { const s = selection(); return s?.rangeCount ? editable(s.anchorNode) : null; }
const selected = () => `${selection() ?? ''}`;
register('selectedText', selected);
// What gets the focus to be edited has the caret in it, at its start if it was elsewhere.
register('caretInto', (host) => {
  const s = selection();
  if (!s || s.rangeCount && host.contains(s.anchorNode)) return;
  const all = document.createTreeWalker(host, 5);
  for (let n; n = all.nextNode();) {
    if (n.nodeType === 3 && /\S/.test(n.data)) { s.collapse(n, 0); return; }
    if (['img', 'video', 'canvas', 'input', 'button', 'br'].includes(n.localName)) break;
  }
  s.collapse(host, 0);
});
register('clickedAt', () => { const s = selection(); if (s?.rangeCount && !s.isCollapsed) s.removeAllRanges(); });
/** The text nodes inside an element that is being edited. */
function textsIn(host) {
  const w = document.createTreeWalker(host, 4), out = [];
  while (w.nextNode()) out.push(w.currentNode);
  return out;
}
const isBlock = (e) => e.nodeType === 1 && /^(block|flex|grid|list-item|table)/.test(global.getComputedStyle(e).display);
function deleteBackward(range, host, forward) {
  // One character, or the join of two blocks.
  let { startContainer: n, startOffset: i } = range;
  if (n.nodeType !== 3) {
    const c = n.childNodes[forward ? i : i - 1];
    if (c?.nodeType === 1 && c.localName === 'br') { c.remove(); return; }
    const inside = c && (c.nodeType === 3 ? c : textsIn(c).at(forward ? 0 : -1));
    if (inside) { n = inside; i = forward ? 0 : inside.length; }
  }
  if (n.nodeType === 3 && (forward ? i < n.length : i > 0)) {
    const segments = [...new Intl.Segmenter().segment(forward ? n.data.slice(i) : n.data.slice(0, i))];
    const size = (forward ? segments[0] : segments.at(-1)).segment.length;
    n.deleteData(forward ? i : i - size, size);
    selection().collapse(n, forward ? i : i - size);
    return;
  }
  const all = textsIn(host), at = all.indexOf(n), other = all[at + (forward ? 1 : -1)];
  const block = (x) => { while (x && x !== host && !isBlock(x)) x = x.parentNode; return x; };
  const [a, b] = forward ? [block(n), other && block(other)] : [other && block(other), block(n)];
  if (a && b && a !== b && !b.contains(a)) {
    const caret = [selection().anchorNode, selection().anchorOffset];
    const end = a.lastChild;
    while (b.firstChild && !isBlock(b.firstChild)) a.append(b.firstChild);
    if (end?.localName === 'br') end.remove();
    if (!b.hasChildNodes()) b.remove();
    if (caret[0].isConnected) selection().collapse(...caret); else if (other) selection().collapse(other, other.length);
  } else if (other) { selection().collapse(other, forward ? 0 : other.length); deleteBackward(selection().getRangeAt(0), host, forward); }
}
function insertText(range, text) {
  let { startContainer: n, startOffset: i } = range;
  if (n.nodeType !== 3) {
    const near = n.childNodes[i - 1]?.nodeType === 3 ? n.childNodes[i - 1] : null;
    if (near) { n = near; i = near.length; } else {
      const t = document.createTextNode('');
      const br = n.childNodes[i];
      n.insertBefore(t, br ?? null);
      if (br?.localName === 'br' && !br.nextSibling) br.remove();
      n = t; i = 0;
    }
  }
  n.insertData(i, text);
  selection().collapse(n, i + text.length);
}
function splitBlock2(range, host) {
  let block = range.startContainer;
  while (block !== host && !isBlock(block)) block = block.parentNode;
  if (block === host) {
    // Bare text in the host becomes paragraphs.
    const p = document.createElement('div');
    let from = range.startContainer;
    if (from === host) from = host.childNodes[Math.max(0, range.startOffset - 1)] ?? null;
    while (from && from.parentNode !== host) from = from.parentNode;
    const first = from;
    if (!first) { host.append(p); p.append(document.createElement('br')); const q = document.createElement('div'); q.append(document.createElement('br')); host.append(q); selection().collapse(q, 0); return; }
    const keep = [range.startContainer, range.startOffset];
    first.before(p);
    p.append(first);
    range = document.createRange();
    range.setStart(...(keep[0] === host ? [p, 1] : keep)); range.collapse(true);
    block = p;
  }
  const rest = document.createRange();
  rest.setStart(range.startContainer, range.startOffset);
  rest.setEnd(block, block.childNodes.length);
  const next = block.cloneNode(false);
  next.removeAttribute('id');
  next.append(rest.extractContents());
  block.after(next);
  for (const b of [block, next]) if (!b.textContent && !b.querySelector('br, img')) b.append(document.createElement('br'));
  const t = textsIn(next).find((x) => x.length);
  if (t) selection().collapse(t, 0); else selection().collapse(next, 0);
}
function moveCaret(how) {
  const [, key, extend_] = /^(\w+?)(\+?)$/.exec(how) ?? [];
  const s = selection(), dir = { ArrowLeft: ['backward', 'character'], ArrowRight: ['forward', 'character'], ArrowUp: ['backward', 'line'], ArrowDown: ['forward', 'line'], Home: ['backward', 'lineboundary'], End: ['forward', 'lineboundary'] }[key];
  if (dir) s.modify(extend_ ? 'extend' : 'move', ...dir);
}
function edit(what, text) {
  const host = selectionHost() ?? editable(N.activeElement());
  if (!host) return false;
  const s = selection();
  if (!s.rangeCount || !host.contains(s.anchorNode)) s.collapse(host, host.childNodes.length);
  if (what === 'move') { moveCaret(text); return true; }
  const plaintext = host.getAttribute('contenteditable').toLowerCase() === 'plaintext-only';
  const init = { inputType: what, data: what === 'insertText' ? text : null, bubbles: true, composed: true };
  if (!N.fire(host, new global.InputEvent('beforeinput', { ...init, cancelable: true }))) return false;
  const range = s.getRangeAt(0), empty = range.collapsed;
  if (!empty) { const n = range.startContainer, i = range.startOffset; range.deleteContents(); s.collapse(n, Math.min(i, n.nodeType === 3 ? n.length : n.childNodes.length)); }
  const at = s.getRangeAt(0);
  switch (what) {
    case 'insertText': case 'insertFromPaste': {
      const lines = text.split(/\r\n|\r|\n/);
      lines.forEach((l, i) => { if (i) lineBreak(s.getRangeAt(0)); if (l) insertText(s.getRangeAt(0), l); });
      break;
    }
    case 'insertParagraph': if (plaintext) lineBreak(at); else splitBlock2(at, host); break;
    case 'insertLineBreak': lineBreak(at); break;
    case 'deleteContentBackward': if (empty) deleteBackward(at, host, false); break;
    case 'deleteContentForward': if (empty) deleteBackward(at, host, true); break;
  }
  N.fire(host, new global.InputEvent('input', init));
  return true;
}
function lineBreak(range) {
  const br = document.createElement('br');
  range.insertNode(br);
  if (!br.nextSibling || br.nextSibling.nodeType === 3 && !br.nextSibling.length && !br.nextSibling.nextSibling) br.after(document.createElement('br'));
  selection().collapse(br.parentNode, [...br.parentNode.childNodes].indexOf(br) + 1);
}
register('editContent', edit);
const around = (tag) => () => {
  const s = selection();
  if (!selectionHost() || s.isCollapsed) return false;
  const r = s.getRangeAt(0), e = document.createElement(tag);
  e.append(r.extractContents()); r.insertNode(e); s.selectAllChildren(e);
  N.fire(editable(e), new global.InputEvent('input', { bubbles: true, inputType: `format${tag}` }));
};
const COMMANDS = {
  __proto__: null,
  inserttext: (v) => edit('insertText', v), insertparagraph: () => edit('insertParagraph', ''), insertlinebreak: () => edit('insertLineBreak', ''),
  delete: () => edit('deleteContentBackward', ''), forwarddelete: () => edit('deleteContentForward', ''),
  inserthtml: (v) => {
    const host = selectionHost();
    if (!host) return false;
    const r = selection().getRangeAt(0), f = r.createContextualFragment(v), last = f.lastChild;
    r.deleteContents(); r.insertNode(f);
    if (last) { r.setStartAfter(last); r.collapse(true); }
    N.fire(host, new global.InputEvent('input', { bubbles: true, inputType: 'insertHTML' }));
  },
  selectall: () => selection().selectAllChildren(selectionHost() ?? document.body),
  bold: around('b'), italic: around('i'), underline: around('u'), strikethrough: around('s'), subscript: around('sub'), superscript: around('sup'),
  stylewithcss: () => {}, defaultparagraphseparator: () => {},
};

// ---- XPath ---------------------------------------------------------------

class XPathResult {
  #v; #t; #i = 0;
  constructor(key, v, type) {
    secret(key);
    const nodes = Array.isArray(v);
    if (type === 0) type = nodes ? 4 : typeof v === 'number' ? 1 : typeof v === 'string' ? 2 : 3;
    if (type >= 4 && !nodes) throw new TypeError("Failed to execute 'evaluate' on 'Document': The result is not a node set, and therefore cannot be converted to the desired type.");
    this.#t = type;
    this.#v = type === 1 ? toNumber(v) : type === 2 ? toString(v) : type === 3 ? toBoolean(v) : v;
  }
  #as(ok, name) { if (!ok) throw new TypeError(`Failed to read the '${name}' property from 'XPathResult': The result type is not a ${name}.`); return this.#v; }
  get resultType() { return this.#t; }
  get numberValue() { return this.#as(this.#t === 1, 'numberValue'); } get stringValue() { return this.#as(this.#t === 2, 'stringValue'); } get booleanValue() { return this.#as(this.#t === 3, 'booleanValue'); }
  get singleNodeValue() { return this.#as(this.#t === 8 || this.#t === 9, 'singleNodeValue')[0] ?? null; }
  get snapshotLength() { return this.#as(this.#t === 6 || this.#t === 7, 'snapshotLength').length; }
  get invalidIteratorState() { return false; }
  iterateNext() { return this.#as(this.#t === 4 || this.#t === 5, 'iterateNext')[this.#i++] ?? null; }
  snapshotItem(i) { return this.#as(this.#t === 6 || this.#t === 7, 'snapshotItem')[i >>> 0] ?? null; }
}
constants(XPathResult, { ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3, UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5, UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7, ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9 });
expose('XPathResult', XPathResult);
const textOf = (n) => n.nodeType === 9 ? n.documentElement?.textContent ?? '' : n.nodeType === 2 ? n.value : n.textContent;
const toString = (v) => Array.isArray(v) ? v.length ? textOf(v[0]) : '' : `${v}`;
const toNumber = (v) => { if (typeof v === 'number') return v; if (typeof v === 'boolean') return +v; const s = toString(v).trim(); return /^-?(\d+(\.\d*)?|\.\d+)$/.test(s) ? Number(s) : NaN; };
const toBoolean = (v) => Array.isArray(v) || typeof v === 'string' ? v.length > 0 : !!v;
const sortNodes = (l) => [...new Set(l)].sort((a, b) => a === b ? 0 : a.compareDocumentPosition(b) & 4 ? -1 : 1);
const parsedPaths = new Map();
/** Parses XPath 1.0 into functions of (node, position, size). */
function parseXPath(src, resolver) {
  const TOKEN_ = /\s*(?:(\d+(?:\.\d*)?|\.\d+)|("[^"]*"|'[^']*')|(\/\/|::|\.\.|!=|<=|>=|[()[\].@,/|+\-=<>*$])|([\p{L}_][\p{L}\p{N}_.\-·]*(?::(?!:)(?:\*|[\p{L}_][\p{L}\p{N}_.\-·]*))?))/uy;
  const t = [];
  const fail = () => { throw error('SyntaxError', `Failed to execute 'evaluate' on 'Document': The string '${src}' is not a valid XPath expression.`); };
  let at = 0;
  while (/\S/.test(src.slice(at))) { TOKEN_.lastIndex = at; const m = TOKEN_.exec(src); if (!m) fail(); at = TOKEN_.lastIndex; t.push(m[1] !== undefined ? ['n', Number(m[1])] : m[2] !== undefined ? ['s', m[2].slice(1, -1)] : m[3] !== undefined ? ['o', m[3]] : ['w', m[4]]); }
  let p = 0;
  const is = (v, k = 'o') => t[p]?.[0] === k && t[p][1] === v;
  const eat = (v, k) => is(v, k) && (p++, true);
  const want = (v) => { if (!eat(v)) fail(); };
  // `*` and names are operators when something came before them.
  const operator = (levels) => {
    const next = levels[0];
    const down = levels.length > 1 ? () => operator(levels.slice(1)) : unary;
    let a = down();
    for (;;) {
      const k = t[p];
      if (!k || !(k[0] === 'o' || k[0] === 'w') || !next.includes(k[1])) return a;
      p++;
      a = binary(k[1], a, down());
    }
  };
  const compare = (op, a, b) => {
    const one = (x, y) => {
      if (op === '=' || op === '!=') { const r = typeof x === 'boolean' || typeof y === 'boolean' ? toBoolean(x) === toBoolean(y) : typeof x === 'number' || typeof y === 'number' ? toNumber(x) === toNumber(y) : toString(x) === toString(y); return op === '=' ? r : !r; }
      x = toNumber(x); y = toNumber(y);
      return op === '<' ? x < y : op === '>' ? x > y : op === '<=' ? x <= y : x >= y;
    };
    if (Array.isArray(a) && typeof b !== 'boolean') return a.some((n) => Array.isArray(b) ? b.some((m) => one(textOf(n), textOf(m))) : one(textOf(n), b));
    if (Array.isArray(b) && typeof a !== 'boolean') return b.some((n) => one(a, textOf(n)));
    return one(a, b);
  };
  const binary = (op, a, b) => (...c) => {
    switch (op) {
      case 'or': return toBoolean(a(...c)) || toBoolean(b(...c));
      case 'and': return toBoolean(a(...c)) && toBoolean(b(...c));
      case '+': return toNumber(a(...c)) + toNumber(b(...c));
      case '-': return toNumber(a(...c)) - toNumber(b(...c));
      case '*': return toNumber(a(...c)) * toNumber(b(...c));
      case 'div': return toNumber(a(...c)) / toNumber(b(...c));
      case 'mod': return toNumber(a(...c)) % toNumber(b(...c));
      default: return compare(op, a(...c), b(...c));
    }
  };
  const expr = () => operator([['or'], ['and'], ['=', '!='], ['<', '>', '<=', '>='], ['+', '-'], ['*', 'div', 'mod']]);
  const unary = () => { if (eat('-')) { const a = unary(); return (...c) => -toNumber(a(...c)); } return union(); };
  const union = () => { let a = path(); while (eat('|')) { const x = a, b = path(); a = (...c) => sortNodes([...x(...c), ...b(...c)]); } return a; };
  const types = ['comment', 'text', 'processing-instruction', 'node'];
  const path = () => {
    const k = t[p];
    if (!k) fail();
    const filter = k[0] === 'n' || k[0] === 's' || is('(') || is('$') || k[0] === 'w' && t[p + 1]?.[1] === '(' && !types.includes(k[1]);
    let start;
    if (filter) {
      start = primary();
      while (is('[')) start = where(start, predicate());
      if (!is('/') && !is('//')) return start;
    } else if (is('/') || is('//')) {
      start = (n) => [n.getRootNode()];
      if (eat('/') && !stepStarts()) return start;
    } else start = (n) => [n];
    if (eat('//')) start = through(start, step1('descendant-or-self', () => true, []));
    else if (filter) want('/');
    start = through(start, step());
    for (;;) {
      if (eat('//')) start = through(through(start, step1('descendant-or-self', () => true, [])), step());
      else if (eat('/')) start = through(start, step());
      else return start;
    }
  };
  const stepStarts = () => t[p] && (t[p][0] === 'w' || is('.') || is('..') || is('@') || is('*'));
  const through = (from, s) => (...c) => sortNodes(from(...c).flatMap(s));
  const where = (from, f) => (...c) => { const l = from(...c); return l.filter((n, i) => holds(f(n, i + 1, l.length), i + 1)); };
  const holds = (v, i) => typeof v === 'number' ? v === i : toBoolean(v);
  const predicate = () => { want('['); const e = expr(); want(']'); return e; };
  const AXES = {
    __proto__: null,
    child: (n) => [...n.childNodes ?? []], parent: (n) => n.nodeType === 2 ? [n.ownerElement] : n.parentNode ? [n.parentNode] : [], self: (n) => [n],
    attribute: (n) => n.nodeType === 1 ? [...n.attributes] : [],
    descendant: (n) => { const o = []; const go = (x) => { for (const c of x.childNodes ?? []) { o.push(c); go(c); } }; go(n); return o; },
    'descendant-or-self': (n) => [n, ...AXES.descendant(n)],
    ancestor: (n) => { const o = []; for (let x = AXES.parent(n)[0]; x; x = x.parentNode) o.push(x); return o; },
    'ancestor-or-self': (n) => [n, ...AXES.ancestor(n)],
    'following-sibling': (n) => { const o = []; for (let x = n.nextSibling; x; x = x.nextSibling) o.push(x); return o; },
    'preceding-sibling': (n) => { const o = []; for (let x = n.previousSibling; x; x = x.previousSibling) o.push(x); return o; },
    following: (n) => AXES['ancestor-or-self'](n).flatMap((a) => AXES['following-sibling'](a).flatMap(AXES['descendant-or-self'])),
    preceding: (n) => AXES['ancestor-or-self'](n).flatMap((a) => AXES['preceding-sibling'](a).flatMap((x) => AXES['descendant-or-self'](x).reverse())),
    namespace: () => [],
  };
  const step1 = (axis, test, filters) => (n) => {
    let l = AXES[axis](n).filter(test);
    for (const f of filters) { const size = l.length; l = l.filter((x, i) => holds(f(x, i + 1, size), i + 1)); }
    return l;
  };
  const step = () => {
    if (eat('.')) return (n) => [n];
    if (eat('..')) return AXES.parent;
    let axis = 'child';
    if (eat('@')) axis = 'attribute';
    else if (t[p]?.[0] === 'w' && t[p + 1]?.[1] === '::') { axis = t[p][1]; p += 2; if (!AXES[axis]) fail(); }
    const k = t[p++];
    if (!k) fail();
    const main = axis === 'attribute' ? 2 : 1;
    let test;
    if (k[1] === '*' && k[0] === 'o') test = (n) => n.nodeType === main;
    else if (k[0] !== 'w') fail();
    else if (types.includes(k[1]) && eat('(')) {
      const target = t[p]?.[0] === 's' ? t[p++][1] : null;
      want(')');
      const type = { comment: 8, text: 3, 'processing-instruction': 7 }[k[1]];
      test = (n) => !type || (n.nodeType === type || type === 3 && n.nodeType === 4) && (target === null || n.target === target);
    } else {
      const [a, b] = k[1].split(':');
      if (b === undefined) test = (n) => n.nodeType === main && (n.localName === a || n.localName === a.toLowerCase() && n.namespaceURI === 'http://www.w3.org/1999/xhtml' && n.ownerDocument instanceof cls('HTMLDocument')) && (main === 2 || n.namespaceURI === null || n.ownerDocument instanceof cls('HTMLDocument') && n.namespaceURI === 'http://www.w3.org/1999/xhtml');
      else {
        const ns = callable(resolver) ? resolver(a) : resolver?.lookupNamespaceURI?.(a) ?? resolver?.lookupNamespaceURI?.call(resolver, a);
        if (!ns) throw error('NamespaceError', `Failed to execute 'evaluate' on 'Document': The string '${src}' contains unresolvable namespaces.`);
        test = (n) => n.nodeType === main && n.namespaceURI === ns && (b === '*' || n.localName === b);
      }
    }
    const filters = [];
    while (is('[')) filters.push(predicate());
    return step1(axis, test, filters);
  };
  const FUNCTIONS = {
    __proto__: null,
    last: () => (n, i, s) => s, position: () => (n, i) => i, count: (a) => (...c) => a(...c).length,
    id: (a) => (...c) => { const v = a(...c); return sortNodes((Array.isArray(v) ? v.map(textOf).join(' ') : toString(v)).split(/\s+/).map((x) => (c[0].ownerDocument ?? c[0]).getElementById(x)).filter(Boolean)); },
    'local-name': (a) => (...c) => (a ? a(...c) : [c[0]])[0]?.localName ?? '', name: (a) => (...c) => { const n = (a ? a(...c) : [c[0]])[0]; return n?.nodeType === 1 || n?.nodeType === 2 ? n.nodeName : ''; },
    'namespace-uri': (a) => (...c) => (a ? a(...c) : [c[0]])[0]?.namespaceURI ?? '',
    string: (a) => (...c) => a ? toString(a(...c)) : textOf(c[0]), concat: (...a) => (...c) => a.map((x) => toString(x(...c))).join(''),
    'starts-with': (a, b) => (...c) => toString(a(...c)).startsWith(toString(b(...c))), contains: (a, b) => (...c) => toString(a(...c)).includes(toString(b(...c))),
    'substring-before': (a, b) => (...c) => { const s = toString(a(...c)), i = s.indexOf(toString(b(...c))); return i < 0 ? '' : s.slice(0, i); },
    'substring-after': (a, b) => (...c) => { const s = toString(a(...c)), x = toString(b(...c)), i = s.indexOf(x); return i < 0 ? '' : s.slice(i + x.length); },
    substring: (a, b, l) => (...c) => { const from = Math.round(toNumber(b(...c))), to = l ? from + Math.round(toNumber(l(...c))) : Infinity; return [...toString(a(...c))].filter((_, i) => i + 1 >= from && i + 1 < to).join(''); },
    'string-length': (a) => (...c) => [...a ? toString(a(...c)) : textOf(c[0])].length, 'normalize-space': (a) => (...c) => (a ? toString(a(...c)) : textOf(c[0])).trim().replace(/[ \t\r\n]+/g, ' '),
    translate: (a, b, d) => (...c) => { const f = [...toString(b(...c))], to = [...toString(d(...c))]; return [...toString(a(...c))].map((x) => { const i = f.indexOf(x); return i < 0 ? x : to[i] ?? ''; }).join(''); },
    boolean: (a) => (...c) => toBoolean(a(...c)), not: (a) => (...c) => !toBoolean(a(...c)), true: () => () => true, false: () => () => false,
    lang: (a) => (...c) => { const l = c[0].closest?.('[lang]')?.getAttribute('lang')?.toLowerCase() ?? '', w = toString(a(...c)).toLowerCase(); return l === w || l.startsWith(`${w}-`); },
    number: (a) => (...c) => a ? toNumber(a(...c)) : toNumber(textOf(c[0])), sum: (a) => (...c) => a(...c).reduce((s, n) => s + toNumber(textOf(n)), 0),
    floor: (a) => (...c) => Math.floor(toNumber(a(...c))), ceiling: (a) => (...c) => Math.ceil(toNumber(a(...c))), round: (a) => (...c) => Math.round(toNumber(a(...c))),
  };
  const primary = () => {
    const k = t[p++];
    if (k[0] === 'n' || k[0] === 's') return () => k[1];
    if (k[1] === '(') { const e = expr(); want(')'); return e; }
    if (k[0] !== 'w' || !FUNCTIONS[k[1]]) fail();
    want('(');
    const args = [];
    if (!is(')')) do args.push(expr()); while (eat(','));
    want(')');
    return FUNCTIONS[k[1]](...args);
  };
  const e = expr();
  if (p < t.length) fail();
  return e;
}
function evaluateXPath(src, context, resolver, type) {
  let f = resolver ? null : parsedPaths.get(src);
  if (!f) { f = parseXPath(src, resolver); if (!resolver) parsedPaths.set(src, f); }
  return new XPathResult(SECRET, f(context, 1, 1), type >>> 0);
}
class XPathEvaluator {
  evaluate(e, c, r, t = 0) { return evaluateXPath(`${e}`, c, r, t); } createExpression(e, r) { return document.createExpression(e, r); } createNSResolver(n) { return n; }
}
expose('XPathEvaluator', XPathEvaluator);
