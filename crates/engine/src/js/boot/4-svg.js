
// ---- the SVG DOM (SVG 2) ---------------------------------------------------

{
const { getAttribute, setAttribute, hasAttribute, removeAttribute, setAttributeNS, getAttributeNS } = Element.prototype;
const XLINK = 'http://www.w3.org/1999/xlink', SVG = 'http://www.w3.org/2000/svg';
const attr = (e, n) => getAttribute.call(e, n),
  /** What an animation shows, or the attribute. */
  seen = (e, n) => N.shownAttribute(e, n) ?? attr(e, n),
  put = (e, n, v) => setAttribute.call(e, n, v);
const num = (v, what = 'value') => { const n = Math.fround(Number(v)); if (!isFinite(n)) throw new TypeError(`Failed to set the '${what}' property: The provided float value is non-finite.`); return n; };
const show = (n) => `${Math.abs(n) >= 1e21 ? n : parseFloat(n.toPrecision(6))}`;
const NUMBER = '[+-]?(?:\\d+\\.?\\d*|\\.\\d+)(?:[eE][+-]?\\d+)?';
const readOnly = () => { throw error('NoModificationAllowedError', 'The object is read-only.'); };
/** Where a value lives: how to read and write its text, and who it belongs to. */
const state = new WeakMap();
const of = (o) => { const s = state.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
const make = (cls, s) => { const o = Object.create(cls.prototype); state.set(o, s); return o; };
const plain = (name, members, statics) => {
  const cls = { [name]: class { constructor() { throw new TypeError('Illegal constructor'); } } }[name];
  extend(cls.prototype, members); if (statics) constants(cls, statics);
  return expose(name, cls);
};

// Lengths and angles.
const UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'];
const viewport = (e) => { const v = e && ownerSvg(e) || e; if (!v) return [0, 0]; const b = viewBox(v); if (b) return [b[2], b[3]];
  const s = v.isConnected ? global.getComputedStyle(v) : null;
  return ['width', 'height'].map((n) => { const k = s && /px$/.test(s[n]) ? parseFloat(s[n]) : NaN; if (k === k) return k; const [u, x] = parseLength(attr(v, n)) ?? [2, 0]; return u === 1 || u > 2 ? x * scaleOf(u, v) : v[n === 'width' ? 'clientWidth' : 'clientHeight']; }); };
const scaleOf = (unit, e, axis) => {
  const [w, h] = unit === 2 ? viewport(e) : [];
  const size = () => e ? parseFloat(global.getComputedStyle(e).fontSize) || 16 : 16;
  switch (unit) {
    case 2: return (axis === 0 ? w : axis === 1 ? h : Math.sqrt((w * w + h * h) / 2)) / 100;
    case 3: return size(); case 4: return e ? N.pixels(e, '1ex') ?? size() / 2 : size() / 2;
    default: if (unit instanceof Sum) return unit.pixels(e, axis); if (typeof unit === 'string') return N.pixels(e, `1${unit}`) ?? 1; break;
    case 6: return 96 / 2.54; case 7: return 96 / 25.4; case 8: return 96; case 9: return 96 / 72; case 10: return 16;
  }
  return 1;
};
/** Units that have no number of their own stand for themselves. */
const LATER = new Set(['cap', 'ch', 'ic', 'lh', 'rem', 'rlh', 'rex', 'rcap', 'rch', 'ric', 'q', ...['', 's', 'l', 'd'].flatMap((k) => ['vw', 'vh', 'vi', 'vb', 'vmin', 'vmax'].map((u) => k + u))]);
const unitName = (u) => UNITS[u] ?? u;
/** A length made by a function; its number is one. */
class Sum {
  constructor(text) { this.text = text; this.later = /\bvar\(/i.test(text); }
  pixels(e, axis) {
    if (this.later) return 0;
    const share = /%/.test(this.text) ? scaleOf(2, e, axis) : 0;
    return N.pixels(e, share ? this.text.replace(new RegExp(`(${NUMBER})%`, 'g'), (_, n) => `${n * share}px`) : this.text) ?? 0;
  }
  show(e) { return this.later ? this.text : /%/.test(this.text) ? this.text.replace(/^\s*(?:min|max|clamp)\(.*\)\s*$/s, 'calc($&)') : `calc(${show(this.pixels(e))}px)`; }
}
const lengthText = ([u, n], e) => u instanceof Sum ? u.show(e) : show(n) + unitName(u);
const parseLength = (text) => {
  const m = new RegExp(`^\\s*(${NUMBER})\\s*(%|[a-z]*)\\s*$`, 'i').exec(text ?? '');
  if (!m && /^\s*(?:calc|min|max|clamp|var)\(.*\)\s*$/is.test(text ?? '')) return [new Sum(text.trim()), 1];
  const u = m && (m[2] === '' ? 1 : UNITS.indexOf(m[2].toLowerCase(), 2));
  if (u < 0 && LATER.has(m[2].toLowerCase())) return [m[2].toLowerCase(), Math.fround(parseFloat(m[1]))];
  return m && u > 0 ? [u, Math.fround(parseFloat(m[1]))] : null;
};
// The state of a length: { get() => [unit, number], set([unit, number]), e, axis }.
const own = (first) => { let v = first; return { get: () => v, set: (x) => { v = x; } }; };
const SVGLength = plain('SVGLength', {
  get unitType() { const [u] = of(this).get(); return typeof u === 'number' ? u : 0; },
  get value() { const s = of(this), [u, n] = s.get(); return Math.fround(n * scaleOf(u, s.e, s.axis)); },
  set value(v) { const s = of(this), [u] = s.get(); v = num(v); if (u instanceof Sum) return void s.set([u.later ? 1 : 5, v]); const k = scaleOf(u, s.e, s.axis); s.set([u, Math.fround(v / (k || 1))]); },
  get valueInSpecifiedUnits() { const [u, n] = of(this).get(); return u instanceof Sum ? 0 : n; },
  set valueInSpecifiedUnits(v) { const s = of(this), [u] = s.get(); s.set([u instanceof Sum ? 5 : u, num(v)]); },
  get valueAsString() { const s = of(this); return lengthText(s.get(), s.e); },
  set valueAsString(v) { const s = of(this), p = parseLength(`${v}`); if (!p || p[0].later && !s.e) throw error('SyntaxError', `The value provided ('${v}') is invalid.`); s.set(p); },
  newValueSpecifiedUnits(u, v) { const s = of(this); need(arguments, 2, 'newValueSpecifiedUnits', 'SVGLength'); u = Number(u); if (!(u >= 1 && u <= 10)) throw error('NotSupportedError', 'Cannot set value with unknown or invalid units.'); s.set([u, num(v)]); },
  convertToSpecifiedUnits(u) { const s = of(this); need(arguments, 1, 'convertToSpecifiedUnits', 'SVGLength'); u = Number(u); if (!(u >= 1 && u <= 10)) throw error('NotSupportedError', 'Cannot convert to unknown or invalid units.'); s.set([u, Math.fround(this.value / (scaleOf(u, s.e, s.axis) || 1))]); },
}, { SVG_LENGTHTYPE_UNKNOWN: 0, SVG_LENGTHTYPE_NUMBER: 1, SVG_LENGTHTYPE_PERCENTAGE: 2, SVG_LENGTHTYPE_EMS: 3, SVG_LENGTHTYPE_EXS: 4, SVG_LENGTHTYPE_PX: 5, SVG_LENGTHTYPE_CM: 6, SVG_LENGTHTYPE_MM: 7, SVG_LENGTHTYPE_IN: 8, SVG_LENGTHTYPE_PT: 9, SVG_LENGTHTYPE_PC: 10 });
const ANGLES = ['', '', 'deg', 'rad', 'grad'], DEGREES = [1, 1, 1, 180 / Math.PI, 0.9];
const parseAngle = (text) => {
  const m = new RegExp(`^\\s*(${NUMBER})(deg|rad|grad|turn)?\\s*$`, 'i').exec(text ?? '');
  if (!m || !isFinite(Math.fround(m[1]))) return null;
  return m[2]?.toLowerCase() === 'turn' ? [2, parseFloat(m[1]) * 360] : [m[2] ? ANGLES.indexOf(m[2].toLowerCase()) : 1, parseFloat(m[1])];
};
const SVGAngle = plain('SVGAngle', {
  get unitType() { return of(this).get()[0]; },
  get value() { const [u, n] = of(this).get(); return Math.fround(n * DEGREES[u]); },
  set value(v) { const s = of(this), [u] = s.get(); s.set([u, num(v) / DEGREES[u]]); },
  get valueInSpecifiedUnits() { return Math.fround(of(this).get()[1]); }, set valueInSpecifiedUnits(v) { const s = of(this); s.set([s.get()[0], num(v)]); },
  get valueAsString() { const [u, n] = of(this).get(); return show(n) + ANGLES[u]; },
  set valueAsString(v) { of(this); const p = parseAngle(`${v}`); if (!p) throw error('SyntaxError', `The value provided ('${v}') is invalid.`); of(this).set(p); },
  newValueSpecifiedUnits(u, v) { of(this); need(arguments, 2, 'newValueSpecifiedUnits', 'SVGAngle'); u = Number(u); if (!(u >= 1 && u <= 4)) throw error('NotSupportedError', 'Cannot set value with unknown or invalid units.'); of(this).set([u, num(v)]); },
  convertToSpecifiedUnits(u) { of(this); need(arguments, 1, 'convertToSpecifiedUnits', 'SVGAngle'); u = Number(u); if (!(u >= 1 && u <= 4)) throw error('NotSupportedError', 'Cannot convert to unknown or invalid units.'); of(this).set([u, this.value / DEGREES[u]]); },
}, { SVG_ANGLETYPE_UNKNOWN: 0, SVG_ANGLETYPE_UNSPECIFIED: 1, SVG_ANGLETYPE_DEG: 2, SVG_ANGLETYPE_RAD: 3, SVG_ANGLETYPE_GRAD: 4 });
const SVGNumber = plain('SVGNumber', { get value() { return of(this).get(); }, set value(v) { of(this).set(num(v)); } });
const RECT = ['x', 'y', 'width', 'height'];
const SVGRect = plain('SVGRect', Object.defineProperties({}, Object.fromEntries(RECT.map((k, i) => [k, {
  get() { return of(this).get()[i]; }, set(v) { const s = of(this), l = [...s.get()]; l[i] = num(v); s.set(l); }, enumerable: true, configurable: true }]))));

// Transforms.
const DOMMatrix = global.DOMMatrix, DOMPoint = global.DOMPoint;
const matrixOf = ([type, a]) => {
  const m = new DOMMatrix();
  switch (type) {
    case 1: return new DOMMatrix(a);
    case 2: return m.translateSelf(a[0], a[1] ?? 0);
    case 3: return m.scaleSelf(a[0], a[1] ?? a[0]);
    case 4: return a.length > 1 ? m.translateSelf(a[1], a[2] ?? 0).rotateSelf(a[0]).translateSelf(-a[1], -(a[2] ?? 0)) : m.rotateSelf(a[0]);
    case 5: return m.skewXSelf(a[0]);
    case 6: return m.skewYSelf(a[0]);
  }
  return m;
};
const TYPES = ['', 'matrix', 'translate', 'scale', 'rotate', 'skewX', 'skewY'], COUNTS = [[], [6], [1, 2], [1, 2], [1, 3], [1], [1]];
const parseTransforms = (text) => {
  const out = [], re = /\s*,?\s*(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^()]*)\)\s*/y;
  while (re.lastIndex < text.length) {
    const m = re.exec(text);
    if (!m) return text.trim() === '' ? [] : out.length && /^\s*$/.test(text.slice(re.lastIndex)) ? out : [];
    const type = TYPES.indexOf(m[1]), a = (m[2].match(new RegExp(NUMBER, 'g')) ?? []).map(parseFloat);
    if (!COUNTS[type].includes(a.length)) return [];
    out.push([type, a]);
    if (re.lastIndex === 0) break;
  }
  return out;
};
const SVGTransform = plain('SVGTransform', {
  get type() { return of(this).get()[0]; },
  get angle() { const [t, a] = of(this).get(); return t >= 4 ? a[0] : 0; },
  get matrix() {
    const s = of(this), m = matrixOf(s.get());
    watch(m, () => s.set([1, [m.a, m.b, m.c, m.d, m.e, m.f]]));
    return m;
  },
  setMatrix(m = {}) { m = DOMMatrix.fromMatrix(m); of(this).set([1, [m.a, m.b, m.c, m.d, m.e, m.f]]); },
  setTranslate(x, y) { of(this).set([2, [num(x), num(y)]]); }, setScale(x, y) { of(this).set([3, [num(x), num(y)]]); },
  setRotate(a, x, y) { a = num(a); x = num(x); y = num(y); of(this).set([4, x || y ? [a, x, y] : [a]]); },
  setSkewX(a) { of(this).set([5, [num(a)]]); }, setSkewY(a) { of(this).set([6, [num(a)]]); },
}, { SVG_TRANSFORM_UNKNOWN: 0, SVG_TRANSFORM_MATRIX: 1, SVG_TRANSFORM_TRANSLATE: 2, SVG_TRANSFORM_SCALE: 3, SVG_TRANSFORM_ROTATE: 4, SVG_TRANSFORM_SKEWX: 5, SVG_TRANSFORM_SKEWY: 6 });
const showTransform = ([t, a]) => `${TYPES[t]}(${a.map(show).join(' ')})`;

// Lists. Each has the values and one object for every item handed out.
const numbers = (text) => (text ?? '').match(new RegExp(NUMBER, 'g'))?.map((v) => Math.fround(parseFloat(v))) ?? [];
/** The same if all of the text is numbers, and nothing otherwise. */
const NUMBERS = /^\s*(?:[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?(?:\s*,\s*(?=[+\-.\d])|\s+|(?=[+\-.])|$))+$/;
const allNumbers = (text, most = Infinity) => { const l = NUMBERS.test(text ?? '') ? numbers(text) : []; return l.length <= most ? l : []; };
const KINDS = {
  length: { cls: SVGLength, parse: (t) => { const l = t.split(/[\s,]+/).filter(Boolean).map(parseLength); return l.includes(null) ? [] : l; }, show: lengthText, join: ' ' },
  number: { cls: SVGNumber, parse: allNumbers, show, join: ' ' },
  point: { cls: DOMPoint, parse: (t) => { const n = allNumbers(t.replace(/,\s*$/, '')), l = []; for (let i = 0; i + 1 < n.length; i += 2) l.push([n[i], n[i + 1]]); return l; }, show: (p) => p.map(show).join(' '), join: ' ' },
  transform: { cls: SVGTransform, parse: parseTransforms, show: showTransform, join: ' ' },
  string: { parse: (t) => t.split(/[\s,]+/).filter(Boolean), show: String, join: ' ' },
  // Every comma parts two, even from nothing.
  commas: { parse: (t) => t.split(',').map((s) => s.trim()), show: String, join: ',' },
};
const detach = (kind, o, v) => { if (kind === 'point') watch(o, null); else state.set(o, { ...state.get(o), ...own(v) }); };
class ListState {
  constructor(kind, e, name, axis, fixed) { Object.assign(this, { kind, e, name, axis, fixed, k: KINDS[kind], text: undefined, values: [], items: [] }); }
  sync() {
    const given = (this.fixed ? seen : attr)(this.e, this.name), t = given ?? '';
    if (given === null && this.kind === 'commas') { this.text = undefined; return this.values = []; }
    if (t !== this.text) {
      this.items.forEach((o, i) => o && detach(this.kind, o, this.values[i]));
      this.text = t; this.values = this.k.parse(t); this.items = [];
    }
    return this.values;
  }
  store() { this.text = this.values.map(this.k.show).join(this.k.join); put(this.e, this.name, this.text); }
  value(o) {
    if (!this.k.cls) return `${o}`;
    if (this.kind === 'point') { if (o === null || typeof o !== 'object') throw new TypeError("parameter 1 is not of type 'SVGPoint'."); return [Number(o.x), Number(o.y)]; }
    if (!(o instanceof this.k.cls)) throw new TypeError(`parameter 1 is not of type '${this.k.cls.name}'.`);
    return of(o).get();
  }
  at(i) {
    if (!this.k.cls) return this.values[i];
    const found = this.items[i];
    if (found) return found;
    return this.items[i] = this.bind(this.kind === 'point' ? new DOMPoint(...this.values[i]) : Object.create(this.k.cls.prototype));
  }
  bind(o) {
    const index = () => this.items.indexOf(o);
    if (this.kind === 'point') {
      watch(o, (p) => { if (this.fixed) readOnly(); this.values[index()] = [p.x, p.y]; this.store(); });
      return o;
    }
    state.set(o, { e: this.e, axis: this.axis, get: () => { const i = index(); return this.values[i]; }, set: (v) => { if (this.fixed) readOnly(); this.values[index()] = v; this.store(); }, list: this });
    return o;
  }
  // An object that is in a list already is copied.
  take(o) {
    if (!this.k.cls) return `${o}`;
    const v = this.value(o);
    if (this.kind === 'point' ? watched.has(o) || !(o instanceof DOMPoint) : of(o).list || of(o).e) o = this.kind === 'point' ? new DOMPoint(...v) : make(this.k.cls, own(v));
    return [o, v];
  }
}
const range = (i, n, what) => { i = Number(i) >>> 0; if (i >= n) throw error('IndexSizeError', `The index provided (${i}) is greater than or equal to the maximum bound (${n}).`); return i; };
function listClass(name, kind) {
  const change = (s) => { if (s.fixed) readOnly(); return s.sync(); };
  const place = (s, i, o, cut) => {
    const t = s.take(o);
    if (!s.k.cls) s.values.splice(i, cut, t);
    else { s.items.length = Math.max(s.items.length, s.values.length); const gone = s.items[i]; if (cut && gone) detach(s.kind, gone, s.values[i]); s.values.splice(i, cut, t[1]); s.items.splice(i, cut, t[0]); s.bind(t[0]); }
    s.store(); return s.at(i);
  };
  const cls = plain(name, {
    get length() { return of(this).sync().length; }, get numberOfItems() { return of(this).sync().length; },
    getItem(i) { const s = of(this); need(arguments, 1, 'getItem', name); return s.at(range(i, s.sync().length)); },
    clear() { const s = of(this); change(s); s.items.forEach((o, i) => o && detach(s.kind, o, s.values[i])); s.values = []; s.items = []; s.store(); },
    initialize(o) { const s = of(this); need(arguments, 1, 'initialize', name); s.value(o); change(s); const t = s.take(o); this.clear(); s.values = []; s.items = []; if (!s.k.cls) { s.values = [t]; s.store(); return t; } s.values = [t[1]]; s.items = [t[0]]; s.bind(t[0]); s.store(); return t[0]; },
    appendItem(o) { const s = of(this); need(arguments, 1, 'appendItem', name); s.value(o); change(s); return place(s, s.values.length, o, 0); },
    insertItemBefore(o, i) { const s = of(this); need(arguments, 2, 'insertItemBefore', name); s.value(o); change(s); return place(s, Math.min(Number(i) >>> 0, s.values.length), o, 0); },
    replaceItem(o, i) { const s = of(this); need(arguments, 2, 'replaceItem', name); s.value(o); change(s); return place(s, range(i, s.values.length), o, 1); },
    removeItem(i) {
      const s = of(this); need(arguments, 1, 'removeItem', name); change(s); i = range(i, s.values.length);
      const o = s.at(i), v = s.values[i]; s.items.length = Math.max(s.items.length, s.values.length);
      s.values.splice(i, 1); s.items.splice(i, 1); if (s.k.cls) detach(s.kind, o, v); s.store(); return o;
    },
  });
  if (kind === 'transform') extend(cls.prototype, {
    createSVGTransformFromMatrix(m = {}) { const t = make(SVGTransform, own([1, [1, 0, 0, 1, 0, 0]])); t.setMatrix(m); return t; },
    consolidate() { const s = of(this); change(s); if (!s.values.length) return null; const m = s.values.reduce((a, v) => a.multiply(matrixOf(v)), new DOMMatrix()); return this.initialize(this.createSVGTransformFromMatrix(m)); },
  });
  hide(cls.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
  const lists = new WeakMap();
  return (e, name, axis, fixed, how = kind) => {
    let m = lists.get(e); if (!m) lists.set(e, m = {});
    return m[name + (fixed ? '!' : '')] ??= (() => {
      const s = new ListState(how, e, name, axis, fixed), o = make(cls, s);
      const index = (k) => typeof k === 'string' && /^(0|[1-9]\d*)$/.test(k) ? Number(k) : -1;
      const p = new Proxy(o, {
        get: (t, k, r) => { const i = index(k); return i >= 0 ? i < s.sync().length ? s.at(i) : undefined : Reflect.get(t, k, r); },
        has: (t, k) => { const i = index(k); return i >= 0 ? i < s.sync().length : Reflect.has(t, k); },
        set: (t, k, v, r) => { const i = index(k); if (i < 0) return Reflect.set(t, k, v, r); if (i >= s.sync().length) return false; p.replaceItem(v, i); return true; },
        ownKeys: (t) => [...Array(s.sync().length).keys()].map(String).concat(Reflect.ownKeys(t)),
        getOwnPropertyDescriptor: (t, k) => { const i = index(k); return i >= 0 ? i < s.sync().length ? { value: s.at(i), writable: true, enumerable: true, configurable: true } : undefined : Reflect.getOwnPropertyDescriptor(t, k); },
      });
      state.set(p, s);
      return p;
    })();
  };
}
const lengthList = listClass('SVGLengthList', 'length'), numberList = listClass('SVGNumberList', 'number'), pointList = listClass('SVGPointList', 'point'),
  transformList = listClass('SVGTransformList', 'transform'), stringList = listClass('SVGStringList', 'string');

const ALIGN = ['', 'none', 'xMinYMin', 'xMidYMin', 'xMaxYMin', 'xMinYMid', 'xMidYMid', 'xMaxYMid', 'xMinYMax', 'xMidYMax', 'xMaxYMax'];
const statics = (prefix, names) => Object.fromEntries(names.map((n, i) => [prefix + n, i]));
const SVGPreserveAspectRatio = plain('SVGPreserveAspectRatio', {
  get align() { return of(this).get()[0]; }, set align(v) { const s = of(this); v = Number(v); if (!(v >= 1 && v <= 10)) throw new TypeError('The alignment provided is invalid.'); s.set([v, s.get()[1]]); },
  get meetOrSlice() { return of(this).get()[1]; }, set meetOrSlice(v) { const s = of(this); v = Number(v); if (!(v === 1 || v === 2)) throw new TypeError('The meetOrSlice provided is invalid.'); s.set([s.get()[0], v]); },
}, { ...statics('SVG_PRESERVEASPECTRATIO_', ['UNKNOWN', ...ALIGN.slice(1).map((n) => n.toUpperCase())]), ...statics('SVG_MEETORSLICE_', ['UNKNOWN', 'MEET', 'SLICE']) });
const parseAspect = (t) => { const m = /^\s*(none|x(?:Min|Mid|Max)Y(?:Min|Mid|Max))(?:\s+(meet|slice))?\s*$/.exec(t ?? ''); return m ? [ALIGN.indexOf(m[1]), m[2] === 'slice' ? 2 : 1] : [6, 1]; };

// What `element.member` gives for each kind of attribute.
const animated = {};
for (const n of ['Length', 'LengthList', 'Number', 'NumberList', 'Integer', 'Boolean', 'Enumeration', 'String', 'Rect', 'Angle', 'PreserveAspectRatio', 'TransformList'])
  animated[n] = plain(`SVGAnimated${n}`, { get baseVal() { return of(this).base(); }, get animVal() { return of(this).anim(); } });
for (const [n, to] of [['Number', num], ['Integer', (v) => Number(v) | 0], ['Boolean', (v) => !!v], ['Enumeration', (v) => Number(v)], ['String', (v) => (isTrusted('TrustedScriptURL', v) ? v : `${v}`)]])
  extend(animated[n].prototype, { get baseVal() { return of(this).base(); }, set baseVal(v) { of(this).put(to(v)); } });
const cache = new WeakMap();
const same = (e, name, f) => { let m = cache.get(e); if (!m) cache.set(e, m = {}); return m[name] ??= f(); };
const pair = (cls, build) => { const base = build(false), anim = build(true); return { cls, base: () => base, anim: () => anim }; };
/** Lengths that cannot be negative. */
const UNSIGNED = new Set(['width', 'height', 'r', 'rx', 'ry']);
const linked = (e, name, parse, write, first) => (fixed) => {
  // What was set last is known better than the text says.
  let text = null, last;
  return {
    e, get: () => { const t = (fixed ? seen : attr)(e, name); return t !== null && t === text ? last : parse(t) ?? first; },
    set: (v) => { if (fixed) readOnly(); put(e, name, text = write(v)); last = UNSIGNED.has(name) && v[1] < 0 ? first : v; },
  };
};
const M = {
  length: (e, n, axis, first = '0') => pair('Length', (fixed) => make(SVGLength, { axis, ...linked(e, n, UNSIGNED.has(n) ? (t) => { const l = parseLength(t); return l && l[1] < 0 ? null : l; } : parseLength, (v) => lengthText(v, e), parseLength(first))(fixed) })),
  angle: (e, n) => pair('Angle', (fixed) => make(SVGAngle, linked(e, n, parseAngle, ([u, v]) => show(v) + ANGLES[u], [1, 0])(fixed))),
  aspect: (e, n) => pair('PreserveAspectRatio', (fixed) => make(SVGPreserveAspectRatio, linked(e, n, parseAspect, ([a, m]) => ALIGN[a] + (a === 1 ? '' : m === 2 ? ' slice' : ' meet'))(fixed))),
  box: (e, n) => ({ ...pair('Rect', (fixed) => make(SVGRect, linked(e, n, (t) => { const l = numbers(t); return l.length === 4 ? l : null; }, (l) => l.map(show).join(' '), [0, 0, 0, 0])(fixed))) }),
  lengths: (e, n, axis) => ({ cls: 'LengthList', base: () => lengthList(e, n, axis), anim: () => lengthList(e, n, axis, true) }),
  numbers: (e, n) => ({ cls: 'NumberList', base: () => numberList(e, n), anim: () => numberList(e, n, null, true) }),
  transforms: (e, n) => ({ cls: 'TransformList', base: () => transformList(e, n), anim: () => transformList(e, n, null, true) }),
  number: (e, n, first = 0, half) => { const which = half ?? 0, most = half === undefined ? 1 : 2; const get = (from) => () => { const t = from(e, n), k = /%\s*$/.test(t ?? '') ? 100 : 1, l = allNumbers(k > 1 ? t.replace(/%\s*$/, '') : t, most); return Math.fround((l[which] ?? (which ? l[0] : undefined) ?? first * k) / k); }; return { cls: 'Number', base: get(attr), anim: get(seen), put: (v) => put(e, n, which ? `${show(numbers(attr(e, n))[0] ?? first)} ${show(v)}` : show(v)) }; },
  integer: (e, n, first = 0, half) => { const which = half ?? 0, most = half === undefined ? 1 : 2; const get = (from) => () => { const l = allNumbers(from(e, n), most); return Math.trunc(l.some((v) => v % 1) ? first : l[which] ?? l[0] ?? first); }; return { cls: 'Integer', base: get(attr), anim: get(seen), put: (v) => put(e, n, which ? `${numbers(attr(e, n))[0] ?? first} ${v}` : `${v}`) }; },
  boolean: (e, n) => { const get = (from) => () => from(e, n)?.trim() === 'true'; return { cls: 'Boolean', base: get(attr), anim: get(seen), put: (v) => put(e, n, `${v}`) }; },
  string: (e, n) => { const get = (from) => () => from(e, n) ?? ''; return { cls: 'String', base: get(attr), anim: get(seen), put: (v) => put(e, n, v) }; },
  href: (e) => { const get = () => attr(e, 'href') ?? getAttributeNS.call(e, XLINK, 'href') ?? ''; return { cls: 'String', base: get, anim: () => N.shownAttribute(e, 'href') ?? get(), put: (v) => { if (e.localName === 'script') v = trustedText('TrustedScriptURL', v, 'SVGScriptElement href'); if (!hasAttribute.call(e, 'href') && getAttributeNS.call(e, XLINK, 'href') !== null) setAttributeNS.call(e, XLINK, 'xlink:href', v); else put(e, 'href', v); } }; },
  enum: (e, n, names, first) => {
    const get = (from) => () => { const i = names.indexOf(from(e, n)?.trim()); return i >= 0 ? i + 1 : first; };
    return { cls: 'Enumeration', base: get(attr), anim: get(seen), put: (v) => { if (!(v >= 1 && v <= names.length)) throw new TypeError(v === 0 ? 'The enumeration value provided is 0, which is not settable.' : `The enumeration value provided (${v}) is larger than the largest allowed value (${names.length}).`); put(e, n, names[v - 1]); } };
  },
};
/** Members that reflect attributes: `{ member: [kind, attribute, ...] }`. */
function reflect(name, table) {
  const c = cls(name); if (!c) return;
  for (const [k, [kind, n = k, ...more]] of Object.entries(table)) extend(c.prototype, Object.defineProperty({}, k, {
    get() { if (!(this instanceof c)) throw new TypeError('Illegal invocation'); return same(this, k, () => { const s = M[kind](this, n, ...more); return make(animated[s.cls], s); }); }, enumerable: true, configurable: true,
  }));
}
const L = (axis, first) => (n) => [n, ['length', n, axis, first]];
const lengths = (spec) => Object.fromEntries(spec.split(' ').map((s) => { const [n, axis, first] = s.split(':'); return L(axis === 'x' ? 0 : axis === 'y' ? 1 : 2, first)(n); }));
const UNIT_TYPES = ['userSpaceOnUse', 'objectBoundingBox'], box = { viewBox: ['box'], preserveAspectRatio: ['aspect'] }, href = { href: ['href'] };
plain('SVGUnitTypes', {}, { SVG_UNIT_TYPE_UNKNOWN: 0, SVG_UNIT_TYPE_USERSPACEONUSE: 1, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX: 2 });
const region = lengths('x:x:-10% y:y:-10% width:x:120% height:y:120%');
reflect('SVGElement', { className: ['string', 'class'] });
reflect('SVGGraphicsElement', { transform: ['transforms'] });
reflect('SVGGeometryElement', { pathLength: ['number'] });
reflect('SVGSVGElement', { ...lengths('x:x y:y width:x:100% height:y:100%'), ...box });
reflect('SVGCircleElement', lengths('cx:x cy:y r')); reflect('SVGEllipseElement', lengths('cx:x cy:y rx:x ry:y'));
reflect('SVGRectElement', lengths('x:x y:y width:x height:y rx:x ry:y')); reflect('SVGLineElement', lengths('x1:x y1:y x2:x y2:y'));
reflect('SVGImageElement', { ...lengths('x:x y:y width:x height:y'), preserveAspectRatio: ['aspect'], ...href });
reflect('SVGUseElement', { ...lengths('x:x y:y width:x height:y'), ...href }); reflect('SVGForeignObjectElement', lengths('x:x y:y width:x height:y'));
reflect('SVGAElement', { target: ['string'], ...href }); reflect('SVGScriptElement', href); reflect('SVGMPathElement', href);
reflect('SVGSymbolElement', box); reflect('SVGViewElement', box); reflect('SVGStopElement', { offset: ['number'] });
reflect('SVGClipPathElement', { clipPathUnits: ['enum', undefined, UNIT_TYPES, 1], transform: ['transforms'] });
reflect('SVGMaskElement', { maskUnits: ['enum', undefined, UNIT_TYPES, 2], maskContentUnits: ['enum', undefined, UNIT_TYPES, 1], ...region });
reflect('SVGFilterElement', { filterUnits: ['enum', undefined, UNIT_TYPES, 2], primitiveUnits: ['enum', undefined, UNIT_TYPES, 1], ...region, ...href });
reflect('SVGPatternElement', { patternUnits: ['enum', undefined, UNIT_TYPES, 2], patternContentUnits: ['enum', undefined, UNIT_TYPES, 1], patternTransform: ['transforms'], ...lengths('x:x y:y width:x height:y'), ...box, ...href });
reflect('SVGGradientElement', { gradientUnits: ['enum', undefined, UNIT_TYPES, 2], gradientTransform: ['transforms'], spreadMethod: ['enum', undefined, ['pad', 'reflect', 'repeat'], 1], ...href });
reflect('SVGLinearGradientElement', lengths('x1:x:0% y1:y:0% x2:x:100% y2:y:0%')); reflect('SVGRadialGradientElement', lengths('cx:x:50% cy:y:50% r::50% fx:x:50% fy:y:50% fr::0%'));
reflect('SVGMarkerElement', { ...lengths('refX:x refY:y markerWidth:x:3 markerHeight:y:3'), markerUnits: ['enum', undefined, ['userSpaceOnUse', 'strokeWidth'], 2], orientAngle: ['angle', 'orient'], ...box });
reflect('SVGTextContentElement', { textLength: ['length', undefined, 0], lengthAdjust: ['enum', undefined, ['spacing', 'spacingAndGlyphs'], 1] });
reflect('SVGTextPositioningElement', { x: ['lengths', undefined, 0], y: ['lengths', undefined, 1], dx: ['lengths', undefined, 0], dy: ['lengths', undefined, 1], rotate: ['numbers'] });
reflect('SVGTextPathElement', { startOffset: ['length', undefined, 0], method: ['enum', undefined, ['align', 'stretch'], 1], spacing: ['enum', undefined, ['auto', 'exact'], 2], side: ['enum', undefined, ['left', 'right'], 1], ...href });
const primitive = { ...lengths('x:x:0% y:y:0% width:x:100% height:y:100%'), result: ['string'] }, in1 = { in1: ['string', 'in'] }, in2 = { in2: ['string'] };
const two = (a, b, n, first = 0, kind = 'number') => ({ [a]: [kind, n, first, 0], [b]: [kind, n, first, 1] }), light = two('kernelUnitLengthX', 'kernelUnitLengthY', 'kernelUnitLength');
const BLEND = ['normal', 'multiply', 'screen', 'darken', 'lighten', 'overlay', 'color-dodge', 'color-burn', 'hard-light', 'soft-light', 'difference', 'exclusion', 'hue', 'saturation', 'color', 'luminosity'];
const FE = {
  Blend: { ...in1, ...in2, mode: ['enum', undefined, BLEND, 1] }, ColorMatrix: { ...in1, type: ['enum', undefined, ['matrix', 'saturate', 'hueRotate', 'luminanceToAlpha'], 1], values: ['numbers'] }, ComponentTransfer: in1,
  Composite: { ...in1, ...in2, operator: ['enum', undefined, ['over', 'in', 'out', 'atop', 'xor', 'arithmetic'], 1], k1: ['number'], k2: ['number'], k3: ['number'], k4: ['number'] },
  ConvolveMatrix: { ...in1, ...two('orderX', 'orderY', 'order', 3, 'integer'), kernelMatrix: ['numbers'], divisor: ['number', undefined, 1], bias: ['number'], targetX: ['integer'], targetY: ['integer'], edgeMode: ['enum', undefined, ['duplicate', 'wrap', 'none'], 1], ...light, preserveAlpha: ['boolean'] },
  DiffuseLighting: { ...in1, surfaceScale: ['number', undefined, 1], diffuseConstant: ['number', undefined, 1], ...light },
  DisplacementMap: { ...in1, ...in2, scale: ['number'], xChannelSelector: ['enum', undefined, ['R', 'G', 'B', 'A'], 4], yChannelSelector: ['enum', undefined, ['R', 'G', 'B', 'A'], 4] },
  DropShadow: { ...in1, dx: ['number', undefined, 2], dy: ['number', undefined, 2], ...two('stdDeviationX', 'stdDeviationY', 'stdDeviation', 2) }, Flood: {}, GaussianBlur: { ...in1, ...two('stdDeviationX', 'stdDeviationY', 'stdDeviation') },
  Image: { preserveAspectRatio: ['aspect'], ...href }, Merge: {}, Morphology: { ...in1, operator: ['enum', undefined, ['erode', 'dilate'], 1], ...two('radiusX', 'radiusY', 'radius') }, Offset: { ...in1, dx: ['number'], dy: ['number'] },
  SpecularLighting: { ...in1, surfaceScale: ['number', undefined, 1], specularConstant: ['number', undefined, 1], specularExponent: ['number', undefined, 1], ...light }, Tile: in1,
  Turbulence: { ...two('baseFrequencyX', 'baseFrequencyY', 'baseFrequency'), numOctaves: ['integer', undefined, 1], seed: ['number'], stitchTiles: ['enum', undefined, ['stitch', 'noStitch'], 2], type: ['enum', undefined, ['fractalNoise', 'turbulence'], 2] },
};
for (const [k, t] of Object.entries(FE)) reflect(`SVGFE${k}Element`, { ...t, ...primitive });
reflect('SVGFEMergeNodeElement', in1); reflect('SVGFEDistantLightElement', { azimuth: ['number'], elevation: ['number'] });
reflect('SVGFEPointLightElement', { x: ['number'], y: ['number'], z: ['number'] });
reflect('SVGFESpotLightElement', { x: ['number'], y: ['number'], z: ['number'], pointsAtX: ['number'], pointsAtY: ['number'], pointsAtZ: ['number'], specularExponent: ['number', undefined, 1], limitingConeAngle: ['number'] });
reflect('SVGComponentTransferFunctionElement', { type: ['enum', undefined, ['identity', 'table', 'discrete', 'linear', 'gamma'], 1], tableValues: ['numbers'], slope: ['number', undefined, 1], intercept: ['number'], amplitude: ['number', undefined, 1], exponent: ['number', undefined, 1], offset: ['number'] });
for (const n of ['GaussianBlur', 'DropShadow']) extend(cls(`SVGFE${n}Element`).prototype, { setStdDeviation(x, y) { put(this, 'stdDeviation', `${show(num(x))} ${show(num(y))}`); } });
constants(cls('SVGGradientElement'), statics('SVG_SPREADMETHOD_', ['UNKNOWN', 'PAD', 'REFLECT', 'REPEAT']));
constants(cls('SVGFEBlendElement'), statics('SVG_FEBLEND_MODE_', ['UNKNOWN', ...BLEND.map((b) => b.replace('-', '_').toUpperCase())]));
constants(cls('SVGFEColorMatrixElement'), statics('SVG_FECOLORMATRIX_TYPE_', ['UNKNOWN', 'MATRIX', 'SATURATE', 'HUEROTATE', 'LUMINANCETOALPHA']));
constants(cls('SVGFECompositeElement'), statics('SVG_FECOMPOSITE_OPERATOR_', ['UNKNOWN', 'OVER', 'IN', 'OUT', 'ATOP', 'XOR', 'ARITHMETIC']));
constants(cls('SVGFEConvolveMatrixElement'), statics('SVG_EDGEMODE_', ['UNKNOWN', 'DUPLICATE', 'WRAP', 'NONE']));
constants(cls('SVGFEDisplacementMapElement'), statics('SVG_CHANNEL_', ['UNKNOWN', 'R', 'G', 'B', 'A']));
constants(cls('SVGFEMorphologyElement'), statics('SVG_MORPHOLOGY_OPERATOR_', ['UNKNOWN', 'ERODE', 'DILATE']));
constants(cls('SVGFETurbulenceElement'), { ...statics('SVG_TURBULENCE_TYPE_', ['UNKNOWN', 'FRACTALNOISE', 'TURBULENCE']), ...statics('SVG_STITCHTYPE_', ['UNKNOWN', 'STITCH', 'NOSTITCH']) });
constants(cls('SVGComponentTransferFunctionElement'), statics('SVG_FECOMPONENTTRANSFER_TYPE_', ['UNKNOWN', 'IDENTITY', 'TABLE', 'DISCRETE', 'LINEAR', 'GAMMA']));
constants(cls('SVGTextContentElement'), statics('LENGTHADJUST_', ['UNKNOWN', 'SPACING', 'SPACINGANDGLYPHS']));
constants(cls('SVGTextPathElement'), { ...statics('TEXTPATH_METHODTYPE_', ['UNKNOWN', 'ALIGN', 'STRETCH']), ...statics('TEXTPATH_SPACINGTYPE_', ['UNKNOWN', 'AUTO', 'EXACT']), ...statics('TEXTPATH_SIDETYPE_', ['UNKNOWN', 'LEFT', 'RIGHT']) });
constants(cls('SVGMarkerElement'), { ...statics('SVG_MARKERUNITS_', ['UNKNOWN', 'USERSPACEONUSE', 'STROKEWIDTH']), ...statics('SVG_MARKER_ORIENT_', ['UNKNOWN', 'AUTO', 'ANGLE']) });
const zoom = statics('SVG_ZOOMANDPAN_', ['UNKNOWN', 'DISABLE', 'MAGNIFY']);
for (const n of ['SVGSVGElement', 'SVGViewElement']) {
  constants(cls(n), zoom);
  extend(cls(n).prototype, { get zoomAndPan() { return attr(this, 'zoomAndPan') === 'disable' ? 1 : 2; }, set zoomAndPan(v) { if (v === 1 || v === 2) put(this, 'zoomAndPan', v === 1 ? 'disable' : 'magnify'); } });
}
extend(cls('SVGMarkerElement').prototype, {
  get orientType() { const e = this; return same(e, 'orientType', () => { const get = (from) => () => /^auto/.test(from(e, 'orient') ?? '') ? 1 : 2; return make(animated.Enumeration, { base: get(attr), anim: get(seen), put: (v) => { if (v !== 1 && v !== 2) throw new TypeError('The enumeration value provided is not settable.'); put(e, 'orient', v === 1 ? 'auto' : '0'); } }); }); },
  setOrientToAuto() { put(this, 'orient', 'auto'); }, setOrientToAngle(a) { put(this, 'orient', a.valueAsString); },
});
for (const n of ['SVGPolygonElement', 'SVGPolylineElement']) extend(cls(n).prototype, { get points() { return pointList(this, 'points'); }, get animatedPoints() { return pointList(this, 'points', null, true); } });
const tests = { get requiredExtensions() { return stringList(this, 'requiredExtensions'); }, get systemLanguage() { return stringList(this, 'systemLanguage', undefined, undefined, 'commas'); } };
for (const n of ['SVGGraphicsElement', 'SVGAnimationElement', 'SVGMaskElement', 'SVGPatternElement']) extend(cls(n).prototype, tests);
const text = (name, attribute = name, first = '') => Object.defineProperty({}, name, { get() { return attr(this, attribute) ?? first; }, set(v) { put(this, attribute, `${v}`); }, enumerable: true, configurable: true });
for (const [n, l] of Object.entries({ SVGAElement: ['download', 'ping', 'rel', 'hreflang', 'type'], SVGScriptElement: ['type'], SVGStyleElement: ['type', 'media', 'title'], SVGImageElement: ['decoding'] })) for (const k of l) extend(cls(n).prototype, text(k, k.toLowerCase(), k === 'decoding' ? 'auto' : ''));
extend(cls('SVGAElement').prototype, { get referrerPolicy() { const v = (attr(this, 'referrerpolicy') ?? '').toLowerCase(); return POLICIES.has(v) ? v : ''; }, set referrerPolicy(v) { put(this, 'referrerpolicy', `${v}`); } });
extend(cls('SVGImageElement').prototype, { get crossOrigin() { const v = attr(this, 'crossorigin'); return v === null ? null : v.toLowerCase() === 'use-credentials' ? 'use-credentials' : 'anonymous'; }, set crossOrigin(v) { if (v === null) removeAttribute.call(this, 'crossorigin'); else put(this, 'crossorigin', `${v}`); }, decode() { return Promise.resolve(); } });
extend(cls('SVGAnimationElement').prototype, {
  get targetElement() {
    const h = attr(this, 'href') ?? getAttributeNS.call(this, XLINK, 'href'), t = h === null ? this.parentNode : h[0] === '#' ? this.getRootNode().getElementById?.(h.slice(1)) : null;
    return t?.namespaceURI === SVG && t.nodeType === 1 ? t : null;
  },
  getStartTime() { const t = N.animationStart(this); if (t === null) throw error('InvalidStateError', 'No current interval.'); return Math.fround(t); },
  getCurrentTime() { const v = ownerSvg(this); return v ? v.getCurrentTime() : 0; },
  getSimpleDuration() { const p = /^\s*(?:(\d+):)?([0-5]\d):([0-5]\d(?:\.\d+)?)\s*$/.exec(attr(this, 'dur') ?? ''); if (p) return Math.fround((p[1] ?? 0) * 3600 + p[2] * 60 + Number(p[3])); const m = /^\s*([\d.]+)(ms|s|min|h)?\s*$/.exec(attr(this, 'dur') ?? ''); if (!m) throw error('NotSupportedError', 'No simple duration defined.'); return parseFloat(m[1]) * ({ ms: 0.001, min: 60, h: 3600 }[m[2]] ?? 1); },
  beginElement() { N.orderAnimation(this, false, 0); }, beginElementAt(t) { need(arguments, 1, 'beginElementAt', 'SVGAnimationElement'); N.orderAnimation(this, false, num(t)); },
  endElement() { N.orderAnimation(this, true, 0); }, endElementAt(t) { need(arguments, 1, 'endElementAt', 'SVGAnimationElement'); N.orderAnimation(this, true, num(t)); },
});

// ---- geometry ----------------------------------------------------------------

function ownerSvg(e) { for (let p = e.parentNode; p?.namespaceURI === SVG; p = p.parentNode) if (p.localName === 'svg') return p; else if (p.localName === 'foreignObject') return null; return null; }
const viewBox = (e) => { const l = numbers(seen(e, 'viewBox')); return l.length === 4 && l[2] >= 0 && l[3] >= 0 ? l : null; };
const value = (e, n) => e[n].animVal.value;
/** What the style says about a place or size, in pixels; nothing if it is up to the element. */
const placed = (e, n) => {
  const v = e.isConnected ? global.getComputedStyle(e)[n] : '';
  if (/^-?[\d.e+-]+px$/.test(v)) return parseFloat(v);
  if (v === 'auto') return null;
  const l = parseLength(v); return l ? l[1] * scaleOf(l[0], e, e[n] ? of(e[n].animVal).axis : 2) : value(e, n);
};
const pen = (() => { let c; return () => c ??= new global.OffscreenCanvas(1, 1).getContext('2d'); })();
const radii = (e) => {
  let [rx, ry] = e.isConnected ? [placed(e, 'rx'), placed(e, 'ry')] : ['rx', 'ry'].map((n) => hasAttribute.call(e, n) ? value(e, n) : null);
  return [rx ?? ry ?? 0, ry ?? rx ?? 0];
};
/** An outline as path data. */
function outline(e) {
  switch (e.localName) {
    case 'path': return (e.isConnected ? global.getComputedStyle(e).d?.match?.(/path\("(.*)"\)/)?.[1] : seen(e, 'd')) || '';
    case 'line': return `M${value(e, 'x1')} ${value(e, 'y1')}L${value(e, 'x2')} ${value(e, 'y2')}`;
    case 'polyline': case 'polygon': { const p = KINDS.point.parse(seen(e, 'points') ?? ''); return p.length ? `M${p.map((q) => q.join(' ')).join('L')}${e.localName === 'polygon' ? 'Z' : ''}` : ''; }
    case 'circle': case 'ellipse': {
      const cx = placed(e, 'cx'), cy = placed(e, 'cy'); let rx, ry;
      if (e.localName === 'circle') rx = ry = placed(e, 'r');
      else [rx, ry] = radii(e);
      return rx > 0 && ry > 0 ? `M${cx + rx} ${cy}A${rx} ${ry} 0 0 1 ${cx} ${cy + ry}A${rx} ${ry} 0 0 1 ${cx - rx} ${cy}A${rx} ${ry} 0 0 1 ${cx} ${cy - ry}A${rx} ${ry} 0 0 1 ${cx + rx} ${cy}Z` : '';
    }
    case 'rect': {
      const [x, y, w, h] = RECT.map((n) => placed(e, n)); if (!(w > 0 && h > 0)) return '';
      let [rx, ry] = radii(e);
      rx = Math.min(rx, w / 2); ry = Math.min(ry, h / 2);
      return rx > 0 && ry > 0 ? `M${x + rx} ${y}H${x + w - rx}A${rx} ${ry} 0 0 1 ${x + w} ${y + ry}V${y + h - ry}A${rx} ${ry} 0 0 1 ${x + w - rx} ${y + h}H${x + rx}A${rx} ${ry} 0 0 1 ${x} ${y + h - ry}V${y + ry}A${rx} ${ry} 0 0 1 ${x + rx} ${y}Z` : `M${x} ${y}H${x + w}V${y + h}H${x}Z`;
    }
  }
  return '';
}
/** Where a shape without lines is. */
const lastMove = (e) => ['path', 'polyline', 'polygon'].includes(e.localName) ? normalized(segments(outline(e))).findLast((s) => s.type === 'M')?.values : undefined;
/** The lines of an outline, each as a list of coordinates. */
const linesOf = (e) => N.pathLines(outline(e));
const lengthOf = (lines) => { let l = 0; for (const p of lines) for (let i = 2; i < p.length; i += 2) l += Math.hypot(p[i] - p[i - 2], p[i + 1] - p[i - 1]); return l; };
const inside = (lines, x, y, evenOdd) => {
  let w = 0;
  for (const p of lines) for (let i = 0, n = p.length; i < n; i += 2) {
    const [x0, y0, x1, y1] = [p[i], p[i + 1], p[(i + 2) % n], p[(i + 3) % n]];
    if (y0 <= y !== y1 <= y && x < x0 + (y - y0) / (y1 - y0) * (x1 - x0)) w += y0 <= y ? 1 : -1;
  }
  return evenOdd ? w % 2 !== 0 : w !== 0;
};
const extendBox = (b, x, y) => b ? [Math.min(b[0], x), Math.min(b[1], y), Math.max(b[2], x), Math.max(b[3], y)] : [x, y, x, y];
const localTransform = (e) => { const l = KINDS.transform.parse(`${N.shownAttribute(e, ' motion') ?? ''} ${seen(e, 'transform') ?? ''}`); return l.reduce((a, v) => a.multiply(matrixOf(v)), new DOMMatrix()); };
/** The characters in a text element: start, end, box, direction, advance and whether glyphs start there. */
function cellsOf(e) {
  const o = ownerSvg(e), b = o && viewBox(o), l = N.textCells(e, b?.[2] || o?.clientWidth || 0, b?.[3] || o?.clientHeight || 0), out = [];
  for (let i = 0; i < l.length; i += 11) out.push({ from: [l[i], l[i + 1]], to: [l[i + 2], l[i + 3]], box: isNaN(l[i + 4]) ? null : [l[i + 4], l[i + 5], l[i + 6], l[i + 7]], turn: l[i + 8], advance: l[i + 9], first: l[i + 10] });
  return out;
}
const cellAt = (e, i) => { const l = cellsOf(e); return l[range(i, l.length)]; };
/** The box around what an element draws: left, top, right, bottom. */
function boxOf(e) {
  const name = e.localName;
  if (['text', 'tspan', 'textPath'].includes(name)) {
    let b = null;
    for (const { box } of cellsOf(e)) if (box) b = extendBox(extendBox(b, box[0], box[1]), box[2], box[3]);
    return b;
  }
  if (e.isConnected && global.getComputedStyle(e).display === 'none') return null;
  if (['image', 'foreignObject'].includes(name)) {
    const [x, y, w, h] = RECT.map((n) => placed(e, n));
    return [x, y, x + (w ?? 0), y + (h ?? 0)];
  }
  if (['g', 'svg', 'a', 'switch', 'use', 'symbol', 'defs', 'clipPath'].includes(name)) {
    let kids = [...e.children], b = null, dx = 0, dy = 0;
    if (name === 'use') { const t = document.getElementById(e.href.animVal.replace(/^#/, '')); kids = t && t !== e && !t.contains(e) ? [t] : []; dx = value(e, 'x'); dy = value(e, 'y'); }
    for (const c of kids) {
      if (!(c instanceof cls('SVGGraphicsElement')) || ['defs', 'symbol', 'clipPath'].includes(c.localName) && name !== 'use' || global.getComputedStyle(c).display === 'none') continue;
      const k = boxOf(c); if (!k) continue;
      // What has a size of nothing is not shown.
      if ((k[0] >= k[2] || k[1] >= k[3]) && ['rect', 'image', 'foreignObject', 'circle', 'ellipse'].includes(c.localName)) continue;
      const m = c.localName === 'svg' ? new DOMMatrix().translateSelf(value(c, 'x'), value(c, 'y')) : localTransform(c);
      for (const [x, y] of [[k[0], k[1]], [k[2], k[1]], [k[0], k[3]], [k[2], k[3]]]) { const p = m.transformPoint({ x, y }); b = extendBox(b, p.x + dx, p.y + dy); }
    }
    return b;
  }
  let b = null;
  for (const p of linesOf(e)) for (let i = 0; i < p.length; i += 2) b = extendBox(b, p[i], p[i + 1]);
  if (!b) { const p = lastMove(e); if (p) return [...p, ...p]; }
  if (!b && name === 'rect') { const [x, y, w, h] = RECT.map((n) => placed(e, n) ?? 0); return [x, y, x + Math.max(0, w), y + Math.max(0, h)]; }
  if (!b && ['circle', 'ellipse'].includes(name)) { const x = placed(e, 'cx'), y = placed(e, 'cy'); return [x, y, x, y]; }
  return b;
}
/** From the coordinates inside an <svg> to those around it. */
function viewMatrix(e) {
  const nested = ownerSvg(e), b = viewBox(e);
  const w = nested ? value(e, 'width') : e.clientWidth, h = nested ? value(e, 'height') : e.clientHeight;
  const m = new DOMMatrix(); if (nested) m.translateSelf(value(e, 'x'), value(e, 'y'));
  if (!b || !b[2] || !b[3]) return m;
  const [align, how] = parseAspect(seen(e, 'preserveAspectRatio'));
  let sx = w / b[2], sy = h / b[3];
  if (align !== 1) { sx = sy = how === 2 ? Math.max(sx, sy) : Math.min(sx, sy); m.translateSelf((w - b[2] * sx) * ((align - 2) % 3) / 2, (h - b[3] * sy) * Math.floor((align - 2) / 3) / 2); }
  return m.scaleSelf(sx, sy).translateSelf(-b[0], -b[1]);
}
function matrixTo(e, screen) {
  if (!e.isConnected) return null;
  let m = new DOMMatrix();
  for (let n = e; n?.namespaceURI === SVG; n = n.parentNode) {
    if (n.localName === 'svg') {
      if (n === e || screen || ownerSvg(n)) m = viewMatrix(n).multiply(m); else if (n !== e) { m = viewMatrix(n).multiply(m); }
      if (!screen) break;
      const at = !ownerSvg(n) && N.contentSpace(n);
      if (at) return new DOMMatrix(at[0]).translateSelf(at[1], at[2]).multiply(m);
      if (!ownerSvg(n)) { const r = n.getBoundingClientRect(); return new DOMMatrix().translateSelf(r.left + n.clientLeft, r.top + n.clientTop).multiply(m); }
    } else m = localTransform(n).multiply(m);
  }
  return m;
}
const rect = ([x, y, r, b]) => make(SVGRect, own([Math.fround(x), Math.fround(y), Math.fround(r - x), Math.fround(b - y)]));
extend(cls('SVGGraphicsElement').prototype, {
  getBBox() { if (!(this instanceof cls('SVGGraphicsElement'))) throw new TypeError('Illegal invocation'); return rect(boxOf(this) ?? [0, 0, 0, 0]); },
  getCTM() { return matrixTo(this, false); }, getScreenCTM() { return matrixTo(this, true); },
  get nearestViewportElement() { return ownerSvg(this); }, get farthestViewportElement() { let e = null; for (let p = ownerSvg(this); p; p = ownerSvg(p)) e = p; return e; },
});
const ARGUMENTS = { M: 2, L: 2, T: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, A: 7, Z: 0 };
/** Path data as segments, up to the first error. */
function segments(d) {
  const out = []; let i = 0;
  const space = () => { while (/[\s,]/.test(d[i] ?? '')) i++; };
  const number = (flag) => { space(); const r = flag ? /[01]/y : /[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?!\.(?!\d))(?:e[+-]?\d+)?/iy; r.lastIndex = i; const m = r.exec(d); if (!m) return NaN; i = r.lastIndex; return Math.fround(m[0]); };
  for (let type = ''; ;) {
    space(); if (i >= d.length) return out;
    if (/[a-z]/i.test(d[i])) type = d[i++]; else if (type === 'M') type = 'L'; else if (type === 'm') type = 'l'; else if (!type || /z/i.test(type)) return out;
    const n = ARGUMENTS[type.toUpperCase()]; if (n === undefined || !out.length && !/m/i.test(type)) return out;
    const values = [];
    for (let k = 0; k < n; k++) { const v = number(n === 7 && (k === 3 || k === 4)); if (v !== v) return out; values.push(v); }
    out.push({ type: /z/i.test(type) ? 'Z' : type, values });
  }
}
/** The same path with absolute moves, lines and cubic curves only. */
function normalized(list) {
  const out = []; let [x, y, sx, sy, cx, cy, last] = [0, 0, 0, 0, 0, 0, ''];
  const add = (type, ...values) => { out.push({ type, values: values.map(Math.fround) }); };
  for (const { type, values: v } of list) {
    const t = type.toUpperCase(), rel = type !== t && t !== 'Z', p = (i) => [v[i] + (rel ? x : 0), v[i + 1] + (rel ? y : 0)];
    const mirrored = /[CS]/.test(last) && t === 'S' || /[QT]/.test(last) && t === 'T' ? [2 * x - cx, 2 * y - cy] : [x, y];
    let end = [x, y];
    if (t === 'M') { end = p(0); add('M', ...end); [sx, sy] = end; }
    else if (t === 'L') { end = p(0); add('L', ...end); }
    else if (t === 'H') { end = [v[0] + (rel ? x : 0), y]; add('L', ...end); }
    else if (t === 'V') { end = [x, v[0] + (rel ? y : 0)]; add('L', ...end); }
    else if (t === 'Z') { end = [sx, sy]; add('Z'); }
    else if (t === 'C' || t === 'S') { const a = t === 'C' ? p(0) : mirrored, k = t === 'C' ? 2 : 0; [cx, cy] = p(k); end = p(k + 2); add('C', ...a, cx, cy, ...end); }
    else if (t === 'Q' || t === 'T') {
      [cx, cy] = t === 'Q' ? p(0) : mirrored; end = t === 'Q' ? p(2) : p(0);
      add('C', x + (cx - x) * 2 / 3, y + (cy - y) * 2 / 3, end[0] + (cx - end[0]) * 2 / 3, end[1] + (cy - end[1]) * 2 / 3, ...end);
    } else { end = p(5); arcs(x, y, v, end, add); }
    [x, y] = end; last = t;
  }
  return out;
}
/** An arc as cubic curves of at most a quarter turn. */
function arcs(x, y, [rx, ry, angle, large, sweep], [ex, ey], add) {
  rx = Math.abs(rx); ry = Math.abs(ry); if (!rx || !ry) return void add('L', ex, ey);
  if (x === ex && y === ey) return;
  const f = angle * Math.PI / 180, s = Math.sin(f), c = Math.cos(f), dx = (x - ex) / 2, dy = (y - ey) / 2;
  const a = c * dx + s * dy, b = -s * dx + c * dy, l = (a / rx) ** 2 + (b / ry) ** 2;
  if (l > 1) { rx *= Math.sqrt(l); ry *= Math.sqrt(l); }
  const d = (rx * b) ** 2 + (ry * a) ** 2, k = Math.sqrt(Math.max(0, ((rx * ry) ** 2 - d) / d)) * (large === sweep ? -1 : 1);
  const u = k * rx * b / ry, w = -k * ry * a / rx, ox = c * u - s * w + (x + ex) / 2, oy = s * u + c * w + (y + ey) / 2;
  const from = Math.atan2((b - w) / ry, (a - u) / rx); let turn = Math.atan2((-b - w) / ry, (-a - u) / rx) - from;
  if (sweep && turn < 0) turn += 2 * Math.PI; else if (!sweep && turn > 0) turn -= 2 * Math.PI;
  const n = Math.ceil(Math.abs(turn) / (Math.PI / 2) - 1e-6), step = turn / n, h = 4 / 3 * Math.tan(step / 4);
  const at = (p, q) => [c * rx * p - s * ry * q + ox, s * rx * p + c * ry * q + oy];
  for (let i = 0; i < n; i++) {
    const p = from + i * step, q = p + step, [cp, sp, cq, sq] = [Math.cos(p), Math.sin(p), Math.cos(q), Math.sin(q)];
    add('C', ...at(cp - h * sp, sp + h * cp), ...at(cq + h * sq, sq - h * cq), ...(i === n - 1 ? [ex, ey] : at(cq, sq)));
  }
}
extend(cls('SVGPathElement').prototype, {
  getPathData(o) { const l = segments(attr(this, 'd') ?? ''); return o?.normalize ? normalized(l) : l; },
  setPathData(list) {
    need(arguments, 1, 'setPathData', 'SVGPathElement');
    if (typeof list?.[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'setPathData' on 'SVGPathElement': The provided value cannot be converted to a sequence.");
    const all = [...list].map((s) => {
      if (s === null || typeof s !== 'object' && typeof s !== 'function' || s.type === undefined || typeof s.values?.[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'setPathData' on 'SVGPathElement': The provided value is not of type 'SVGPathSegment'.");
      return { type: `${s.type}`, values: [...s.values].map((v) => Math.fround(Number(v))) };
    });
    const good = ({ type, values: v }, i) => type.length === 1 && v.length === ARGUMENTS[type.toUpperCase()] && v.every(Number.isFinite) && (i || /m/i.test(type)) && (v.length !== 7 || v.slice(3, 5).every((f) => f === 0 || f === 1));
    const n = all.findIndex((s, i) => !good(s, i));
    put(this, 'd', (n < 0 ? all : all.slice(0, n)).map((s) => [s.type, ...s.values.map((v) => Number(v.toPrecision(6)))].join(' ')).join(' '));
  },
  getPathSegmentAtLength(d) {
    need(arguments, 1, 'getPathSegmentAtLength', 'SVGPathElement'); d = num(d);
    const list = segments(attr(this, 'd') ?? ''); if (!list.length) return null;
    let last = list[0], l = 0;
    if (d <= 0) return last;
    for (let i = 1; i < list.length; i++) {
      last = list[i];
      l = lengthOf(N.pathLines(list.slice(0, i + 1).map((s) => s.type + s.values.join(' ')).join(' ')));
      if (d <= l + 1e-4 * l) break;
    }
    return last;
  },
});
extend(cls('SVGGeometryElement').prototype, {
  getTotalLength() { return Math.fround(lengthOf(linesOf(this))); },
  getPointAtLength(d) {
    need(arguments, 1, 'getPointAtLength', 'SVGGeometryElement'); d = num(d);
    const lines = linesOf(this); let last;
    if (!lines.length) { const p = lastMove(this); if (!p && (!this.isConnected || !outline(this))) throw error('InvalidStateError', "The element's path is empty."); return new DOMPoint(...p ?? []); }
    d = Math.max(0, d);
    for (const p of lines) {
      last ??= [p[0], p[1]];
      for (let i = 2; i < p.length; i += 2) {
        const l = Math.hypot(p[i] - p[i - 2], p[i + 1] - p[i - 1]);
        if (d <= l) { const t = l ? d / l : 0; return new DOMPoint(p[i - 2] + (p[i] - p[i - 2]) * t, p[i - 1] + (p[i + 1] - p[i - 1]) * t); }
        d -= l; last = [p[i], p[i + 1]];
      }
    }
    return new DOMPoint(...last);
  },
  isPointInFill({ x = 0, y = 0 } = {}) {
    const lines = linesOf(this); x = Number(x); y = Number(y);
    return inside(lines, x, y, global.getComputedStyle(this).fillRule === 'evenodd') || crosses(lines.map((p) => [...p, p[0], p[1]]), [x, y, x, y].map((v, i) => v + (i < 2 ? -1e-5 : 1e-5)));
  },
  isPointInStroke({ x = 0, y = 0 } = {}) {
    const s = global.getComputedStyle(this), wide = parseFloat(s.strokeWidth) || 0, c = pen(), d = outline(this);
    if (!(wide > 0) || !d) return false;
    c.lineWidth = wide; c.lineCap = s.strokeLinecap; c.lineJoin = s.strokeLinejoin; c.miterLimit = parseFloat(s.strokeMiterlimit) || 4;
    let dashes = s.strokeDasharray === 'none' ? [] : s.strokeDasharray.split(',').map((v) => { const l = parseLength(v); return l ? l[1] * scaleOf(l[0], this, 2) : 0; });
    let from = parseFloat(s.strokeDashoffset) || 0;
    const whole = dashes.length && hasAttribute.call(this, 'pathLength') ? this.pathLength.animVal : 0;
    if (whole > 0) { const k = this.getTotalLength() / whole; dashes = dashes.map((v) => v * k); from *= k; }
    c.setLineDash(dashes); c.lineDashOffset = from;
    return c.isPointInStroke(new global.Path2D(d), Number(x), Number(y));
  },
});
extend(cls('SVGTextContentElement').prototype, {
  getNumberOfChars() { return cellsOf(this).length; },
  getComputedTextLength() { return cellsOf(this).reduce((a, c) => a + (c.first ? c.advance : 0), 0); },
  getSubStringLength(i, n) {
    need(arguments, 2, 'getSubStringLength', 'SVGTextContentElement');
    const l = cellsOf(this); i = range(i, l.length); return l.slice(i, i + (Number(n) >>> 0)).reduce((a, c) => a + (c.first ? c.advance : 0), 0);
  },
  getStartPositionOfChar(i) { need(arguments, 1, 'getStartPositionOfChar', 'SVGTextContentElement'); return new DOMPoint(...cellAt(this, i).from); },
  getEndPositionOfChar(i) { need(arguments, 1, 'getEndPositionOfChar', 'SVGTextContentElement'); return new DOMPoint(...cellAt(this, i).to); },
  getExtentOfChar(i) { need(arguments, 1, 'getExtentOfChar', 'SVGTextContentElement'); return rect(cellAt(this, i).box ?? [0, 0, 0, 0]); },
  getRotationOfChar(i) { need(arguments, 1, 'getRotationOfChar', 'SVGTextContentElement'); return cellAt(this, i).turn; },
  getCharNumAtPosition(p = undefined) {
    const { x = 0, y = 0 } = p ?? {}; return cellsOf(this).findIndex(({ box: b, first }) => first && b && x >= b[0] && x < b[2] && y >= b[1] && y < b[3]);
  },
  selectSubString(i, n) {
    need(arguments, 2, 'selectSubString', 'SVGTextContentElement');
    const l = cellsOf(this); i = range(i, l.length); const end = Math.min(i + (Number(n) >>> 0), l.length), at = (k) => N.textSpot(this, 0, 0, k), a = at(i), s = global.getSelection();
    if (end === i) s.collapse(...a); else { const b = at(end - 1); s.setBaseAndExtent(a[0], a[1], b[0], b[1] + 1); }
  },
});
extend(cls('SVGElement').prototype, { get ownerSVGElement() { return ownerSvg(this); }, get viewportElement() { return ownerSvg(this); } });
const SHOWN = ['path', 'rect', 'circle', 'ellipse', 'line', 'polyline', 'polygon', 'text', 'image', 'use'];
/** From the coordinates inside an element to those inside an <svg> around it, or nothing if that isn't around it. */
const matrixIn = (svg, e) => {
  let m = new DOMMatrix();
  for (let n = e; n?.namespaceURI === SVG; n = n.parentNode) { if (n === svg) return m; m = (n.localName === 'svg' ? viewMatrix(n) : localTransform(n)).multiply(m); }
  return null;
};
/** Whether a rectangle has a part of some lines, within a distance. */
const crosses = (lines, [x0, y0, x1, y1]) => lines.some((p) => {
  for (let i = 0; i + 1 < p.length; i += 2) {
    const ax = p[i], ay = p[i + 1], bx = p[i + 2] ?? ax, by = p[i + 3] ?? ay; let from = 0, to = 1;
    const fine = [[ax - bx, ax - x0], [bx - ax, x1 - ax], [ay - by, ay - y0], [by - ay, y1 - ay]].every(([d, q]) => {
      if (d === 0) return q >= 0;
      if (d < 0) from = Math.max(from, q / d); else to = Math.min(to, q / d);
      return from <= to;
    });
    if (fine) return true;
  }
  return false;
});
const moved = (lines, m) => lines.map((p) => { const out = []; for (let i = 0; i < p.length; i += 2) { const q = m.transformPoint({ x: p[i], y: p[i + 1] }); out.push(q.x, q.y); } return out; });
const cornersOf = ([x0, y0, x1, y1]) => [x0, y0, x1, y0, x1, y1, x0, y1, x0, y0];
/** Whether what an element draws is touched by a rectangle, or all inside of it. */
function touches(e, m, r, all) {
  const s = global.getComputedStyle(e), name = e.localName;
  if (s.display === 'none' || s.visibility !== 'visible' && s.visibility !== '') return false;
  const covers = (lines, evenOdd) => crosses(lines, r) || inside(lines, r[0], r[1], evenOdd);
  if (all) { const b = boxOf(e); if (!b) return false; const p = moved([cornersOf(b)], m)[0]; return p.every((v, i) => i % 2 ? v >= r[1] && v <= r[3] : v >= r[0] && v <= r[2]); }
  const clip = /^url\("?#(.*?)"?\)/.exec(s.clipPath)?.[1], c = clip && e.getRootNode().getElementById?.(clip);
  if (c?.localName === 'clipPath' && !covers([...c.children].flatMap((k) => moved(linesOf(k), m.multiply(localTransform(k)))))) return false;
  if (name === 'use') {
    const t = e.getRootNode().getElementById?.(e.href.animVal.replace(/^#/, '')); if (!t || t.contains(e)) return false;
    const at = m.translate(value(e, 'x'), value(e, 'y')), some = (k, q) => SHOWN.includes(k.localName) ? touches(k, q, r, all) : [...k.children].some((j) => some(j, q.multiply(localTransform(j))));
    return some(t, at.multiply(localTransform(t)));
  }
  if (name === 'text') return cellsOf(e).some(({ box: b }) => b && covers(moved([cornersOf(b)], m)));
  if (name === 'image') { const b = boxOf(e); return !!b && covers(moved([cornersOf(b)], m)); }
  const lines = linesOf(e), there = moved(lines, m);
  if (s.fill !== 'none' && name !== 'line' && covers(there, s.fillRule === 'evenodd')) return true;
  const half = (parseFloat(s.strokeWidth) || 0) / 2;
  if (s.stroke === 'none' || !half) return false;
  // Everything within half the width of the line.
  const i = m.inverse(), q = moved([cornersOf(r)], i)[0];
  const near = (x, y, ax, ay, bx, by) => { const dx = bx - ax, dy = by - ay, l = dx * dx + dy * dy, t = l ? Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / l)) : 0; return Math.hypot(ax + dx * t - x, ay + dy * t - y) <= half; };
  return crosses(there, r) || lines.some((p) => {
    for (let k = 0; k + 3 < p.length; k += 2) for (let j = 0; j + 3 < q.length; j += 2) if (near(q[j], q[j + 1], p[k], p[k + 1], p[k + 2], p[k + 3]) || near(p[k], p[k + 1], q[j], q[j + 1], q[j + 2], q[j + 3]) || near(p[k + 2], p[k + 3], q[j], q[j + 1], q[j + 2], q[j + 3])) return true;
    return false;
  });
}
const rectOf = (r, how) => { if (!(r instanceof SVGRect)) throw new TypeError(`Failed to execute '${how}' on 'SVGSVGElement': parameter ${how[0] === 'g' ? 1 : 2} is not of type 'SVGRect'.`); return [r.x, r.y, r.x + r.width, r.y + r.height]; };
/** Containers match if all that they show does. */
function checks(svg, e, r, how) {
  need(arguments, 4, how, 'SVGSVGElement');
  if (!(e instanceof cls('SVGElement'))) throw new TypeError(`Failed to execute '${how}' on 'SVGSVGElement': parameter 1 is not of type 'SVGElement'.`);
  const b = rectOf(r, how), all = how === 'checkEnclosure';
  const one = (k) => { const m = matrixIn(svg, k); return !!m && touches(k, m, b, all); };
  if (SHOWN.includes(e.localName)) return one(e);
  if (!['g', 'svg', 'a', 'switch'].includes(e.localName)) return false;
  const inner = [...e.querySelectorAll('*')].filter((k) => SHOWN.includes(k.localName) && k.namespaceURI === SVG && !k.closest('defs, symbol, marker, pattern, clipPath, mask'));
  return inner.length > 0 && inner.every(one);
}
function finds(svg, r, around, how) {
  const b = rectOf(r, how), all = how === 'getEnclosureList';
  const list = [...(around && svg.contains(around) ? around : svg).querySelectorAll('*')].filter((k) => SHOWN.includes(k.localName) && k.namespaceURI === SVG && !k.closest('defs, symbol, marker, pattern, clipPath, mask') && global.getComputedStyle(k).pointerEvents !== 'none');
  return N.nodeList(...(around && !svg.contains(around) ? [] : list).filter((k) => { const m = matrixIn(svg, k); return !!m && touches(k, m, b, all); }));
}
const times = new WeakMap();
extend(cls('SVGSVGElement').prototype, {
  get currentScale() { return times.get(this)?.scale ?? 1; }, set currentScale(v) { v = num(v); if (!ownerSvg(this)) times.set(this, { ...times.get(this), scale: num(v) }); },
  get currentTranslate() { return same(this, 'currentTranslate', () => new DOMPoint()); },
  createSVGNumber: () => make(SVGNumber, own(0)), createSVGLength: () => make(SVGLength, own([1, 0])), createSVGAngle: () => make(SVGAngle, own([1, 0])),
  createSVGPoint: () => new DOMPoint(), createSVGMatrix: () => new DOMMatrix(), createSVGRect: () => make(SVGRect, own([0, 0, 0, 0])),
  createSVGTransform: () => make(SVGTransform, own([1, [1, 0, 0, 1, 0, 0]])), createSVGTransformFromMatrix(m) { const t = this.createSVGTransform(); t.setMatrix(m); return t; },
  getElementById(id) { need(arguments, 1, 'getElementById', 'SVGSVGElement'); return this.querySelector(`[id="${`${id}`.replace(/["\\]/g, '\\$&')}"]`); },
  suspendRedraw(wait) { need(arguments, 1, 'suspendRedraw', 'SVGSVGElement'); return 1; }, unsuspendRedraw(id) { need(arguments, 1, 'unsuspendRedraw', 'SVGSVGElement'); }, unsuspendRedrawAll() {}, forceRedraw() {}, deselectAll() { global.getSelection()?.removeAllRanges(); },
  pauseAnimations() { N.animationClock(this, 'pause', 0); }, unpauseAnimations() { N.animationClock(this, 'resume', 0); }, animationsPaused() { return N.animationClock(this, 'paused', 0) === 1; },
  getCurrentTime() { return Math.fround(N.animationClock(this, 'time', 0)); }, setCurrentTime(v) { need(arguments, 1, 'setCurrentTime', 'SVGSVGElement'); N.animationClock(this, 'seek', num(v)); },
  checkIntersection(e, r) { return checks(this, e, r, 'checkIntersection'); }, checkEnclosure(e, r) { return checks(this, e, r, 'checkEnclosure'); },
  getIntersectionList(r, around) { return finds(this, r, around, 'getIntersectionList'); }, getEnclosureList(r, around) { return finds(this, r, around, 'getEnclosureList'); },
});
}
