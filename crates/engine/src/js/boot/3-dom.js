// ---- members of documents ------------------------------------------------

/** Like `extend`, but keeps what is already there. */
function fill(cls, members) {
  const o = {};
  for (const k of Reflect.ownKeys(members)) if (!has(cls.prototype, k)) Object.defineProperty(o, k, Object.getOwnPropertyDescriptor(members, k));
  return extend(cls.prototype, o);
}
const isPage = (d) => d === document;
const cls = (name) => global[name];

fill(Document, {
  get location() { return isPage(this) ? location : null; },
  set location(v) { if (isPage(this)) location.href = v; },
  get defaultView() { return isPage(this) ? global : null; },
  get cookie() { return isPage(this) ? N.cookie() : ''; },
  set cookie(v) { if (isPage(this)) N.setCookie(`${v}`); },
  get readyState() { return isPage(this) ? N.readyState() : 'complete'; },
  get currentScript() { return isPage(this) ? N.currentScript() : null; },
  get referrer() { return isPage(this) ? N.referrer() : ''; },
  get URL() { return isPage(this) ? N.pageUrl() : 'about:blank'; },
  get documentURI() { return this.URL; },
  get domain() { return isPage(this) ? pageParts()[HOSTNAME] : ''; }, set domain(v) {},
  get lastModified() {
    const d = new Date(), two = (n) => `${n}`.padStart(2, '0');
    return `${two(d.getMonth() + 1)}/${two(d.getDate())}/${d.getFullYear()} ${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
  },
  get activeElement() { return isPage(this) ? N.activeElement() : null; },
  hasFocus() { return isPage(this); },
  get visibilityState() { return isPage(this) ? 'visible' : 'hidden'; },
  get hidden() { return !isPage(this); },
  get webkitVisibilityState() { return this.visibilityState; }, get webkitHidden() { return this.hidden; },
  get prerendering() { return false; }, get wasDiscarded() { return false; },
  write(...a) { if (isPage(this)) N.write(a.join('')); },
  writeln(...a) { if (isPage(this)) N.write(`${a.join('')}\n`); },
  open(...a) { if (a.length > 2) return global.open(...a); if (isPage(this)) N.openDocument(); return this; },
  close() { if (isPage(this)) N.closeDocument(); },
  get fonts() { return isPage(this) ? fonts : null; },
  get scrollingElement() { return this.compatMode === 'BackCompat' ? this.body : this.documentElement; },
  get designMode() { return 'off'; }, set designMode(v) {},
  get dir() { return this.documentElement?.dir ?? ''; }, set dir(v) { if (this.documentElement) this.documentElement.dir = v; },
  get fullscreenElement() { return null; }, get fullscreenEnabled() { return false; }, get fullscreen() { return false; },
  exitFullscreen() { return Promise.reject(new TypeError('Document not active')); },
  get webkitFullscreenElement() { return null; }, get webkitFullscreenEnabled() { return false; },
  get pictureInPictureElement() { return null; }, get pictureInPictureEnabled() { return false; }, get pointerLockElement() { return null; },
  exitPointerLock() {}, getAnimations() { return []; },
  get timeline() { return { get currentTime() { return N.now(); } }; },
  get featurePolicy() { return { allowsFeature: () => true, features: () => [], allowedFeatures: () => [], getAllowlistForFeature: () => [] }; },
  queryCommandSupported(c) { return has(COMMANDS, `${c}`.toLowerCase()); },
  queryCommandEnabled(c) { return has(COMMANDS, `${c}`.toLowerCase()) && selectionHost() !== null; },
  queryCommandState() { return false; }, queryCommandValue() { return ''; }, queryCommandIndeterm() { return false; },
  execCommand(command, ui = false, value = '') {
    command = `${command}`.toLowerCase();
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
const fonts = new FontFaceSet(SECRET);
Object.defineProperty(document, 'location', { get: { location() { return location; } }.location, set: { location(v) { location.href = v; } }.location, enumerable: true, configurable: false });
delete Document.prototype.location;
fill(ShadowRoot, {
  get activeElement() { return N.activeIn(this); },
  get fullscreenElement() { return null; }, get pointerLockElement() { return null; }, get pictureInPictureElement() { return null; },
  getAnimations() { return []; },
});

// ---- validation of forms -------------------------------------------------

const custom = new WeakMap(), touched = new WeakSet();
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
const URL_LIKE = (s) => { const p = N.url(s.trim()); return !!p; };
const EMAIL = /^[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$/;
const TEXTS = new Set(['text', 'search', 'url', 'tel', 'email', 'password']);

/** The reasons why the value of a control is not acceptable. */
function problems(e) {
  const p = {};
  const c = custom.get(e);
  if (c?.flags) Object.assign(p, c.flags);
  if (c?.message) p.customError = true;
  if (!('value' in e) || e.localName === 'button' || e.localName === 'output') return p;
  const v = e.value, type = isInput(e) ? e.type : e.localName;
  if (e.required) {
    if (type === 'checkbox') p.valueMissing = !e.checked;
    else if (type === 'radio') p.valueMissing = !group(e).some((r) => r.checked);
    else if (type === 'file') p.valueMissing = !e.files?.length;
    else if (type === 'select') { const o = e.selectedOptions; p.valueMissing = !o.length || !e.multiple && e.size <= 1 && o[0].value === '' && e.options[0] === o[0]; }
    else if (!['hidden', 'range', 'color', 'submit', 'reset', 'button', 'image'].includes(type)) p.valueMissing = v === '';
  }
  if (type === 'textarea' || TEXTS.has(type)) {
    if (touched.has(e)) {
      if (e.maxLength >= 0 && v.length > e.maxLength) p.tooLong = true;
      if (e.minLength > 0 && v && v.length < e.minLength) p.tooShort = true;
    }
    if (v && type !== 'textarea') {
      const each = type === 'email' && e.multiple ? v.split(',').map((x) => x.trim()) : [v];
      if (type === 'email' && !each.every((x) => EMAIL.test(x)) || type === 'url' && !URL_LIKE(v)) p.typeMismatch = true;
      const pattern = e.getAttribute('pattern');
      if (pattern !== null) {
        let r;
        try { new RegExp(pattern, 'v'); r = new RegExp(`^(?:${pattern})$`, 'v'); } catch { }
        if (r && !each.every((x) => r.test(x))) p.patternMismatch = true;
      }
    }
  } else if (has(FORMATS, type) && v) {
    const f = FORMATS[type], n = f.read(v), { min, max, step, base } = limits(e, f);
    if (type === 'time' && min > max) { if (n > max && n < min) p.rangeUnderflow = p.rangeOverflow = true; } else {
      if (n < min) p.rangeUnderflow = true;
      if (n > max) p.rangeOverflow = true;
    }
    if (step === step && n === n && !near(n - base, step)) p.stepMismatch = true;
  }
  return p;
}
function group(e) {
  if (!e.name) return [e];
  const root = e.form ?? e.getRootNode();
  return [...root.querySelectorAll('input[type=radio i]')].filter((r) => r.name === e.name && r.form === e.form);
}
const validityOf = new WeakMap();
class ValidityState {
  constructor(key, e) { secret(key); validityOf.set(this, e); }
  get valid() { const p = problems(validityOf.get(this)); return !Object.keys(p).some((k) => p[k]); }
}
for (const k of ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'])
  Object.defineProperty(ValidityState.prototype, k, { get: { [k]() { return !!problems(validityOf.get(this))[k]; } }[k], enumerable: true, configurable: true });
expose('ValidityState', ValidityState);
const barred = (e) => N.isDisabled(e) || e.closest('datalist') !== null || ['object', 'output', 'fieldset'].includes(e.localName)
  || ['hidden', 'reset', 'button'].includes(e.type) || e.readOnly === true && (isInput(e) || e.localName === 'textarea');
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
  setCustomValidity(message) { need(arguments, 1, 'setCustomValidity', this.constructor.name); custom.set(this, { ...custom.get(this), message: `${message}` }); },
};
function complain(e) { e.focus(); N.log('info', say(e)); }
for (const n of ['Input', 'Select', 'TextArea', 'Button', 'Output', 'FieldSet', 'Object']) fill(cls(`HTML${n}Element`), validation);
document.addEventListener('input', (e) => { if (e.isTrusted) touched.add(e.composedPath()[0]); }, true);
const LISTED = new Set(['input', 'select', 'textarea', 'button']);
const invalidIn = (form) => {
  const bad = [];
  for (const e of [...form.elements]) if ((LISTED.has(e.localName) || custom.has(e)) && !isValid(e) && N.fire(e, 'invalid', false, true)) bad.push(e); else if (LISTED.has(e.localName) && !isValid(e)) bad.quiet = true;
  return bad;
};
const checkForm = (form, tell) => { const bad = invalidIn(form); if (tell && bad.length) complain(bad[0]); return !bad.length && !bad.quiet; };
fill(cls('HTMLFormElement'), { checkValidity() { return checkForm(this, false); }, reportValidity() { return checkForm(this, true); } });
register('validateForm', (form) => checkForm(form, true));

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
    if (!f) throw error('InvalidStateError', "Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.");
    this.value = isFinite(n) ? f.write(n) : '';
  },
  get valueAsDate() {
    if (!['date', 'month', 'week', 'time'].includes(this.type)) return null;
    const n = this.valueAsNumber;
    return n !== n ? null : new Date(this.type === 'month' ? Date.UTC(1970, n, 1) : n);
  },
  set valueAsDate(d) {
    if (!['date', 'month', 'week', 'time'].includes(this.type)) throw error('InvalidStateError', "Failed to set the 'valueAsDate' property on 'HTMLInputElement': This input element does not support Date values.");
    if (d === null || +d !== +d) { this.value = ''; return; }
    this.value = FORMATS[this.type].write(this.type === 'month' ? (d.getUTCFullYear() - 1970) * 12 + d.getUTCMonth() : +d);
  },
  stepUp(n = 1) { stepBy(this, n | 0, 'stepUp'); }, stepDown(n = 1) { stepBy(this, -(n | 0), 'stepDown'); },
  showPicker() {},
  get files() { return this.type === 'file' ? chosen(this) : null; }, set files(v) { if (v instanceof FileList) picked.set(this, v); },
});
fill(cls('HTMLSelectElement'), { showPicker() {} });
const picked = new WeakMap();
function chosen(e) { let l = picked.get(e); if (!l) picked.set(e, l = newFileList([])); return l; }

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

// ---- dialogs and popovers ------------------------------------------------

const returned = new WeakMap(), before = new WeakMap(), modals = [];
const focusIn = (e) => {
  const to = e.querySelector('[autofocus]') ?? [...e.querySelectorAll('button, input, select, textarea, a[href], [tabindex]')].find((x) => N.wantsFocus(x));
  if (to) to.focus(); else if (N.wantsFocus(e)) e.focus();
};
const toggled = (e, oldState, newState) => setTimeout(() => N.fire(e, new global.ToggleEvent('toggle', { oldState, newState })));
const beforeToggle = (e, oldState, newState) => N.fire(e, new global.ToggleEvent('beforetoggle', { oldState, newState, cancelable: newState === 'open' }));
fill(cls('HTMLDialogElement'), {
  get returnValue() { return returned.get(this) ?? ''; }, set returnValue(v) { returned.set(this, `${v}`); },
  show() {
    if (this.open) { if (modals.includes(this)) throw error('InvalidStateError', "Failed to execute 'show' on 'HTMLDialogElement': The dialog is already open as modal, and therefore cannot be opened as non-modal."); return; }
    if (!beforeToggle(this, 'closed', 'open')) return;
    before.set(this, N.activeElement());
    this.setAttribute('open', '');
    toggled(this, 'closed', 'open');
    focusIn(this);
  },
  showModal() {
    const fail = (m) => { throw error('InvalidStateError', `Failed to execute 'showModal' on 'HTMLDialogElement': ${m}`); };
    if (this.open) { if (modals.includes(this)) return; fail("The element already has an 'open' attribute, and therefore cannot be opened modally."); }
    if (!this.isConnected) fail('The element is not in a Document.');
    if (!beforeToggle(this, 'closed', 'open')) return;
    before.set(this, N.activeElement());
    this.setAttribute('open', '');
    N.setLayer(this, 2);
    modals.push(this);
    toggled(this, 'closed', 'open');
    focusIn(this);
  },
  close(value = undefined) {
    if (value !== undefined) this.returnValue = value;
    if (!this.open) return;
    beforeToggle(this, 'open', 'closed');
    this.removeAttribute('open');
    N.setLayer(this, 0);
    const i = modals.indexOf(this);
    if (i >= 0) modals.splice(i, 1);
    toggled(this, 'open', 'closed');
    before.get(this)?.focus?.({ preventScroll: true });
    before.delete(this);
    setTimeout(() => N.fire(this, 'close'));
  },
  requestClose(value = undefined) { if (this.open && N.fire(this, 'cancel', false, true)) this.close(value); },
  get closedBy() { return this.getAttribute('closedby') ?? (modals.includes(this) ? 'closerequest' : 'none'); }, set closedBy(v) { this.setAttribute('closedby', v); },
});
register('closeDialog', (form, submitter) => {
  const d = form.closest('dialog');
  if (d?.open) d.close(submitter?.hasAttribute('value') ? submitter.getAttribute('value') : undefined);
});
const popovers = [];
const isOpen = (e) => popovers.includes(e);
const isAuto = (e) => e.popover !== 'manual';
function openPopover(e, name) {
  if (e.popover === null) throw error('NotSupportedError', `Failed to execute '${name}' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.`);
  if (!e.isConnected) throw error('InvalidStateError', `Failed to execute '${name}' on 'HTMLElement': Invalid on disconnected popover elements.`);
  if (isOpen(e)) return;
  if (!beforeToggle(e, 'closed', 'open')) return;
  if (isAuto(e)) for (const p of [...popovers].reverse()) if (isAuto(p) && !p.contains(e) && !(invoker.get(e) && p.contains(invoker.get(e)))) closePopover(p);
  popovers.push(e);
  N.setLayer(e, 1);
  toggled(e, 'closed', 'open');
  const f = e.querySelector('[autofocus]') ?? (e.hasAttribute('autofocus') ? e : null);
  if (f) f.focus();
}
function closePopover(e) {
  const i = popovers.indexOf(e);
  if (i < 0) return;
  if (isAuto(e)) for (const p of popovers.slice(i + 1).reverse()) if (isAuto(p)) closePopover(p);
  beforeToggle(e, 'open', 'closed');
  const at = popovers.indexOf(e);
  if (at >= 0) popovers.splice(at, 1);
  N.setLayer(e, 0);
  toggled(e, 'open', 'closed');
}
const invoker = new WeakMap();
fill(HTMLElement, {
  showPopover(o = {}) { if (o?.source) invoker.set(this, o.source); openPopover(this, 'showPopover'); },
  hidePopover() { closePopover(this); },
  togglePopover(force = undefined) {
    if (force !== null && typeof force === 'object') force = force.force;
    if (isOpen(this) && force !== true) closePopover(this); else if (!isOpen(this) && force !== false) openPopover(this, 'togglePopover');
    return isOpen(this);
  },
  attachInternals() {
    const name = this.localName;
    if (!name.includes('-') || !definitions.has(name)) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to non-custom elements.");
    if (internals.has(this)) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached.");
    const i = new ElementInternals(SECRET, this);
    internals.set(this, i);
    return i;
  },
  get editContext() { return null; },
  get virtualKeyboardPolicy() { return ''; }, set virtualKeyboardPolicy(v) {},
});
const targetOf = (b, name) => { const id = b.getAttribute(name); return id ? b.getRootNode().querySelector(`#${CSS.escape(id)}`) : null; };
for (const n of ['HTMLButtonElement', 'HTMLInputElement']) fill(cls(n), {
  get popoverTargetElement() { return targetOf(this, 'popovertarget'); }, set popoverTargetElement(e) { if (e) this.setAttribute('popovertarget', e.id); else this.removeAttribute('popovertarget'); },
  get popoverTargetAction() { const a = this.getAttribute('popovertargetaction')?.toLowerCase(); return a === 'show' || a === 'hide' ? a : 'toggle'; }, set popoverTargetAction(v) { this.setAttribute('popovertargetaction', v); },
  get commandForElement() { return targetOf(this, 'commandfor'); }, set commandForElement(e) { if (e) this.setAttribute('commandfor', e.id); else this.removeAttribute('commandfor'); },
  get command() { return this.getAttribute('command') ?? ''; }, set command(v) { this.setAttribute('command', v); },
});
register('pressedButton', (b) => {
  const t = b.commandForElement;
  if (t) {
    const c = b.command;
    const e = new Event('command', { cancelable: true });
    hide(e, 'command', c); hide(e, 'source', b);
    if (!N.fire(t, e)) return;
    if (c === 'show-modal' && !t.open) t.showModal?.();
    else if (c === 'close') t.close?.(b.hasAttribute('value') ? b.value : undefined);
    else if (c === 'request-close') t.requestClose?.();
    else if (c === 'show-popover' || c === 'toggle-popover' || c === 'hide-popover') { invoker.set(t, b); if (t.popover !== null) t.togglePopover(c === 'show-popover' ? true : c === 'hide-popover' ? false : undefined); }
    return;
  }
  const p = b.popoverTargetElement, a = b.popoverTargetAction;
  if (!p || p.popover === null) return;
  invoker.set(p, b);
  if (isOpen(p) && a !== 'show') closePopover(p); else if (!isOpen(p) && a !== 'hide') openPopover(p, 'showPopover');
});
document.addEventListener('pointerup', (e) => {
  if (!e.isTrusted || !popovers.length) return;
  const path = e.composedPath();
  for (const p of [...popovers].reverse()) if (isAuto(p)) {
    const b = invoker.get(p);
    if (path.includes(p) || b && path.includes(b)) break;
    closePopover(p);
  }
});
global.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || !e.isTrusted || e.defaultPrevented) return;
  const p = popovers.findLast(isAuto);
  if (p) closePopover(p); else modals.at(-1)?.requestClose();
});
document.addEventListener('DOMContentLoaded', () => setTimeout(() => {
  for (const d of document.querySelectorAll('details[open]')) toggled(d, 'closed', 'open');
}), { once: true });

const internals = new WeakMap();
class CustomStateSet {
  #s = new Set();
  constructor(key) { secret(key); }
  get size() { return this.#s.size; }
  add(v) { this.#s.add(`${v}`); return this; } delete(v) { return this.#s.delete(`${v}`); } has(v) { return this.#s.has(`${v}`); } clear() { this.#s.clear(); }
  keys() { return this.#s.keys(); } values() { return this.#s.values(); } entries() { return this.#s.entries(); } forEach(f, self) { this.#s.forEach((x) => Reflect.apply(f, self, [x, x, this])); }
  [Symbol.iterator]() { return this.#s.values(); }
}
expose('CustomStateSet', CustomStateSet);
class ElementInternals {
  #e; #states = new CustomStateSet(SECRET); #anchor;
  constructor(key, e) { secret(key); this.#e = e; }
  get shadowRoot() { return N.shadowOf(this.#e); }
  get form() { const id = this.#e.getAttribute('form'); return id ? document.getElementById(id) : this.#e.closest('form'); }
  get labels() { return this.#e.id ? document.querySelectorAll(`label[for="${CSS.escape(this.#e.id)}"]`) : document.createDocumentFragment().childNodes; }
  get states() { return this.#states; }
  get willValidate() { return true; }
  get validity() { return new ValidityState(SECRET, this.#e); }
  get validationMessage() { return custom.get(this.#e)?.message ?? ''; }
  setFormValue(v) { formValues.set(this.#e, v); }
  setValidity(flags = {}, message = '', anchor = undefined) {
    if (Object.values(flags).some(Boolean) && !message) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
    custom.set(this.#e, { flags, message: `${message}` }); this.#anchor = anchor;
  }
  checkValidity() { return this.validity.valid || (N.fire(this.#e, 'invalid', false, true), false); }
  reportValidity() { return this.checkValidity(); }
}
const ariaNames = Object.getOwnPropertyNames(Element.prototype).filter((n) => n.startsWith('aria'));
for (const n of ['role', ...ariaNames]) { const m = new WeakMap(); Object.defineProperty(ElementInternals.prototype, n, { get() { return m.get(this) ?? null; }, set(v) { m.set(this, v); }, enumerable: true, configurable: true }); }
expose('ElementInternals', ElementInternals);
const formValues = new WeakMap();

// ---- media, images and canvases ------------------------------------------

class MediaError { #c; constructor(key, c) { secret(key); this.#c = c; } get code() { return this.#c; } get message() { return ''; } }
constants(MediaError, { MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 });
expose('MediaError', MediaError);
class TimeRanges { constructor(key) { secret(key); } get length() { return 0; } start() { throw error('IndexSizeError', 'The index provided (0) is greater than or equal to the maximum bound (0).'); } end() { return this.start(); } }
expose('TimeRanges', TimeRanges);
const mediaState = new WeakMap();
const media = (e) => { let s = mediaState.get(e); if (!s) mediaState.set(e, s = { volume: 1, muted: null, rate: 1 }); return s; };
constants(cls('HTMLMediaElement'), { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3, HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 });
// Sound and video are not played yet; pages see files that never load.
fill(cls('HTMLMediaElement'), {
  play() { return Promise.reject(error('NotSupportedError', 'The element has no supported sources.')); },
  pause() {}, load() {}, canPlayType() { return ''; }, fastSeek() {},
  get paused() { return true; }, get ended() { return false; }, get seeking() { return false; }, get duration() { return NaN; },
  get currentTime() { return 0; }, set currentTime(v) {}, get readyState() { return 0; }, get networkState() { return this.currentSrc || this.src ? 3 : 0; },
  get currentSrc() { return ''; }, get error() { return null; }, get buffered() { return new TimeRanges(SECRET); }, get seekable() { return new TimeRanges(SECRET); }, get played() { return new TimeRanges(SECRET); },
  get volume() { return media(this).volume; }, set volume(v) { v = Number(v); if (!(v >= 0 && v <= 1)) throw error('IndexSizeError', `Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (${v}) is outside the range [0, 1].`); media(this).volume = v; toVolume(this); },
  get muted() { return media(this).muted ?? this.defaultMuted ?? false; }, set muted(v) { media(this).muted = !!v; toVolume(this); },
  get playbackRate() { return media(this).rate; }, set playbackRate(v) { media(this).rate = Number(v); },
  get defaultPlaybackRate() { return 1; }, set defaultPlaybackRate(v) {}, get preservesPitch() { return true; }, set preservesPitch(v) {},
  get srcObject() { return null; }, set srcObject(v) {}, get mediaKeys() { return null; },
  get textTracks() { return []; }, addTextTrack() { return { cues: [], addCue() {}, removeCue() {}, mode: 'disabled' }; }, captureStream() { throw error('NotSupportedError', 'Not supported.'); },
  setSinkId() { return Promise.resolve(); }, get sinkId() { return ''; },
});
const toVolume = (e) => setTimeout(() => N.fire(e, 'volumechange'));
fill(cls('HTMLVideoElement'), {
  get videoWidth() { return 0; }, get videoHeight() { return 0; }, get webkitDecodedFrameCount() { return 0; }, getVideoPlaybackQuality() { return { creationTime: N.now(), droppedVideoFrames: 0, totalVideoFrames: 0 }; },
  requestVideoFrameCallback() { return 1; }, cancelVideoFrameCallback() {}, requestPictureInPicture() { return Promise.reject(error('NotSupportedError', 'Not supported.')); },
});
fill(cls('HTMLImageElement'), {
  decode() {
    return new Promise((ok, no) => {
      const bad = () => no(error('EncodingError', 'The source image cannot be decoded.'));
      if (this.complete) { if (this.naturalWidth) ok(); else bad(); return; }
      this.addEventListener('load', () => ok(), { once: true });
      this.addEventListener('error', bad, { once: true });
    });
  },
  get x() { return Math.round(this.getBoundingClientRect().x); }, get y() { return Math.round(this.getBoundingClientRect().y); },
});
class ImageData {
  #d; #w; #h;
  constructor(a, b, c) {
    if (typeof a === 'number') { this.#w = a >>> 0; this.#h = b >>> 0; this.#d = new global.Uint8ClampedArray(this.#w * this.#h * 4); } else {
      this.#d = a; this.#w = b >>> 0; this.#h = c === undefined || typeof c === 'object' ? a.length / 4 / this.#w : c >>> 0;
      if (this.#d.length !== this.#w * this.#h * 4) throw error('IndexSizeError', "Failed to construct 'ImageData': The input data length is not equal to (4 * width * height).");
    }
    if (!this.#w || !this.#h) throw error('IndexSizeError', "Failed to construct 'ImageData': The source width or height is zero or not a number.");
  }
  get data() { return this.#d; } get width() { return this.#w; } get height() { return this.#h; } get colorSpace() { return 'srgb'; }
}
expose('ImageData', ImageData);
fill(cls('HTMLCanvasElement'), {
  getContext() { return null; },
  toDataURL() { return 'data:,'; },
  toBlob(f) { setTimeout(() => call(f, undefined, null)); },
});

// Animations are not run: they are over at once, at their end.
class Animation extends EventTarget {
  #e; #ready = Promise.resolve(this); #state = 'finished'; #done = Promise.withResolvers();
  constructor(effect = null) {
    super(); this.#e = effect;
    setTimeout(() => { this.#done.resolve(this); N.fire(this, new Event('finish')); });
  }
  get effect() { return this.#e; } get finished() { return this.#done.promise; } get ready() { return this.#ready; } get playState() { return this.#state; }
  get currentTime() { return 0; } set currentTime(v) {} get startTime() { return 0; } set startTime(v) {} get playbackRate() { return 1; } set playbackRate(v) {}
  get id() { return ''; } set id(v) {} get pending() { return false; } get timeline() { return document.timeline; } get replaceState() { return 'active'; }
  play() {} pause() {} reverse() {} finish() {} cancel() { this.#state = 'idle'; } persist() {} commitStyles() {} updatePlaybackRate() {}
}
N.handlers(Animation.prototype, ['finish', 'cancel', 'remove']);
expose('Animation', Animation);
class KeyframeEffect {
  #t; #k; #o;
  constructor(target, keyframes, options = {}) { this.#t = target; this.#k = keyframes; this.#o = typeof options === 'number' ? { duration: options } : options ?? {}; }
  get target() { return this.#t; } getKeyframes() { return Array.isArray(this.#k) ? this.#k : []; } setKeyframes(k) { this.#k = k; }
  getTiming() { return { ...this.#o }; } getComputedTiming() { return { ...this.#o, progress: 1 }; } updateTiming(o) { this.#o = { ...this.#o, ...o }; }
}
expose('KeyframeEffect', KeyframeEffect);
fill(Element, {
  animate(keyframes, options = {}) {
    const o = typeof options === 'number' ? { duration: options } : options ?? {};
    // What an animation leaves behind is kept as a style.
    if ((o.fill === 'forwards' || o.fill === 'both') && keyframes) {
      const last = Array.isArray(keyframes) ? keyframes.at(-1) : Object.fromEntries(Object.entries(keyframes).map(([k, v]) => [k, Array.isArray(v) ? v.at(-1) : v]));
      for (const k of Object.keys(last ?? {})) if (this.style && k in this.style && k !== 'offset' && k !== 'easing') this.style[k] = last[k];
    }
    return new Animation(new KeyframeEffect(this, keyframes, options));
  },
  getAnimations() { return []; },
  requestFullscreen() { return Promise.reject(new TypeError('fullscreen error')); }, webkitRequestFullscreen() {},
  requestPointerLock() { return Promise.reject(error('NotSupportedError', 'Not supported.')); },
  setPointerCapture() {}, releasePointerCapture() {}, hasPointerCapture() { return false; },
  computedStyleMap() {
    const s = global.getComputedStyle(this);
    const typed = (v) => { const m = /^(-?[\d.]+(?:e-?\d+)?)([a-z%]*)$/i.exec(v); return m ? new CSSUnitValue(m[1], m[2] === '%' ? 'percent' : m[2] || 'number') : new CSSKeywordValue(v); };
    return { get: (n) => { const v = s.getPropertyValue(n); return v === '' ? undefined : typed(v); }, has: (n) => s.getPropertyValue(n) !== '', getAll: (n) => [typed(s.getPropertyValue(n))] };
  },
  get currentCSSZoom() { return 1; },
});
for (const n of ['HTMLIFrameElement', 'HTMLObjectElement', 'HTMLFrameElement']) if (cls(n)) fill(cls(n), { get contentDocument() { return null; }, get contentWindow() { return null; }, getSVGDocument() { return null; } });
fill(cls('HTMLScriptElement'), {});
extend(cls('HTMLScriptElement'), { supports(type) { return ['classic', 'module', 'importmap'].includes(`${type}`); } });
for (const [n, tag, set] of [['Image', 'img', (e, [w, h]) => { if (w !== undefined) e.width = w; if (h !== undefined) e.height = h; }],
  ['Audio', 'audio', (e, [src]) => { e.preload = 'auto'; if (src !== undefined) e.src = src; }],
  ['Option', 'option', (e, [text, value, selectedNow, now]) => { if (text !== undefined && text !== '') e.textContent = text; if (value !== undefined) e.value = value; if (selectedNow) e.defaultSelected = true; if (now !== undefined) e.selected = !!now; }]]) {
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
})
