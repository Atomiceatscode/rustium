// ---- CSS Typed OM (css-typed-om-1) ----------------------------------------

/** What CSS value objects are made of, apart from those with simple fields. */
const typedState = new WeakMap();
const typedOf = (o) => {
  const s = typedState.get(o);
  if (!s) throw new TypeError('Illegal invocation');
  return s;
};

/** Units with the kind of quantity, and how much of the canonical one they are. */
const UNIT_KINDS = {
  number: ['number', 1], percent: ['percent', 1],
  px: ['length', 1], cm: ['length', 96 / 2.54], mm: ['length', 96 / 25.4], q: ['length', 96 / 101.6], in: ['length', 96], pt: ['length', 4 / 3], pc: ['length', 16],
  deg: ['angle', 1], grad: ['angle', 0.9], rad: ['angle', 180 / Math.PI], turn: ['angle', 360],
  s: ['time', 1], ms: ['time', 0.001], hz: ['frequency', 1], khz: ['frequency', 1000],
  dppx: ['resolution', 1], x: ['resolution', 1], dpi: ['resolution', 1 / 96], dpcm: ['resolution', 2.54 / 96], fr: ['flex', 1],
};
for (const u of ['em', 'rem', 'ex', 'rex', 'ch', 'rch', 'ic', 'ric', 'cap', 'rcap', 'lh', 'rlh', 'cqw', 'cqh', 'cqi', 'cqb', 'cqmin', 'cqmax',
  ...['vw', 'vh', 'vi', 'vb', 'vmin', 'vmax'].flatMap((v) => [v, `s${v}`, `l${v}`, `d${v}`])]) UNIT_KINDS[u] = ['length', null];
const CANONICAL_UNITS = { length: 'px', angle: 'deg', time: 's', frequency: 'hz', resolution: 'dppx', flex: 'fr', number: 'number', percent: 'percent' };
const NUMERIC_BASES = ['length', 'angle', 'time', 'frequency', 'resolution', 'flex', 'percent'];
const lower = (s) => `${s}`.replace(/[A-Z]/g, (c) => c.toLowerCase());
const unitText = (u) => u === 'percent' ? '%' : u === 'number' ? '' : u;
const numberText = (v) => {
  const s = `${v}`;
  return s.includes('e-') ? v.toFixed(20).replace(/\.?0+$/, '') || '0' : s.includes('e') ? BigInt(Math.round(v)).toString() : s;
};

// Types: how often each kind of quantity is a factor.
const typeOfUnit = (unit) => {
  const kind = UNIT_KINDS[unit]?.[0];
  return kind === 'number' ? { of: {}, hint: null } : { of: { [kind]: 1 }, hint: null };
};
const withHint = (t, hint) => {
  if (hint === null) return t;
  const of = { ...t.of };
  if (of.percent) { const p = of.percent; delete of.percent; of[hint] = (of[hint] ?? 0) + p; }
  return { of, hint };
};
const powers = (t) => NUMERIC_BASES.filter((k) => t.of[k]);
const alike = (a, b) => NUMERIC_BASES.every((k) => (a.of[k] ?? 0) === (b.of[k] ?? 0));
function addTypes(a, b) {
  if (a.hint !== null && b.hint !== null && a.hint !== b.hint) return null;
  const hint = a.hint ?? b.hint;
  [a, b] = [withHint(a, hint), withHint(b, hint)];
  if (alike(a, b)) return { of: { ...a.of }, hint };
  if ((a.of.percent || b.of.percent) && [...powers(a), ...powers(b)].some((k) => k !== 'percent')) {
    for (const h of NUMERIC_BASES) {
      if (h === 'percent') continue;
      const [x, y] = [withHint(a, h), withHint(b, h)];
      if (alike(x, y)) return { of: { ...x.of }, hint: h };
    }
  }
  return null;
}
function multiplyTypes(a, b) {
  if (a.hint !== null && b.hint !== null && a.hint !== b.hint) return null;
  const hint = a.hint ?? b.hint;
  [a, b] = [withHint(a, hint), withHint(b, hint)];
  const of = {};
  for (const k of NUMERIC_BASES) { const n = (a.of[k] ?? 0) + (b.of[k] ?? 0); if (n) of[k] = n; }
  return { of, hint };
}
const invertType = (t) => ({ of: Object.fromEntries(Object.entries(t.of).map(([k, n]) => [k, -n])), hint: t.hint });
const matchesKind = (t, ...kinds) => {
  const p = powers(t);
  if (p.length === 0) return kinds.includes('number');
  return p.length === 1 && t.of[p[0]] === 1 && kinds.includes(p[0]) && (p[0] === 'percent' || t.hint === null || kinds.includes('percent'));
};

/** Sums of products of units as lists of [value, units with powers]. */
const sameUnits = (a, b) => { const k = Object.keys(a); return k.length === Object.keys(b).length && k.every((u) => a[u] === b[u]); };
function addSums(lists) {
  const out = [];
  for (const l of lists) for (const [v, m] of l) {
    const old = out.find((o) => sameUnits(o[1], m));
    if (old) old[0] += v; else out.push([v, { ...m }]);
  }
  return out;
}
function sumOf(v) {
  const s = typedOf(v);
  switch (s.op) {
    case 'unit': {
      const [kind, k] = UNIT_KINDS[lower(s.unit)];
      const unit = k === null ? lower(s.unit) : CANONICAL_UNITS[kind];
      return [[s.value * (k ?? 1), unit === 'number' ? {} : { [unit]: 1 }]];
    }
    case 'sum': {
      const all = s.values.map(sumOf);
      if (all.includes(null)) return null;
      const out = addSums(all);
      // Quantities of different kinds have no sum.
      return out;
    }
    case 'negate': return sumOf(s.values[0])?.map(([n, m]) => [-n, m]) ?? null;
    case 'invert': {
      const l = sumOf(s.values[0]);
      return l?.length === 1 ? [[1 / l[0][0], Object.fromEntries(Object.entries(l[0][1]).map(([u, n]) => [u, -n]))]] : null;
    }
    case 'product': {
      let out = [[1, {}]];
      for (const x of s.values) {
        const l = sumOf(x);
        if (l === null) return null;
        out = addSums([out.flatMap(([a, m]) => l.map(([b, n]) => {
          const u = { ...m };
          for (const k in n) { u[k] = (u[k] ?? 0) + n[k]; if (!u[k]) delete u[k]; }
          return [a * b, u];
        }))]);
      }
      return out;
    }
    default: {
      const all = s.values.map(sumOf);
      if (all.some((l) => l === null || l.length !== 1 || !sameUnits(l[0][1], all[0][0][1]))) return null;
      const n = all.map((l) => l[0][0]);
      const v = s.op === 'min' ? Math.min(...n) : s.op === 'max' ? Math.max(...n) : Math.max(n[0], Math.min(n[1], n[2]));
      return [[v, all[0][0][1]]];
    }
  }
}
const unitOfSum = ([v, m]) => {
  const k = Object.entries(m);
  if (k.length === 0) return new CSSUnitValue(v, 'number');
  return k.length === 1 && k[0][1] === 1 ? new CSSUnitValue(v, k[0][0]) : null;
};
/** The same quantity in another unit, or null. */
function convertUnit(v, unit) {
  const { value, unit: old } = typedOf(v);
  const [a, b] = [UNIT_KINDS[lower(old)], UNIT_KINDS[lower(unit)]];
  if (!b || a[0] !== b[0]) return null;
  if (lower(old) === lower(unit)) return new CSSUnitValue(value, unit);
  return a[1] === null || b[1] === null ? null : new CSSUnitValue(value * a[1] / b[1], unit);
}

class CSSStyleValue {
  constructor(...a) { secret(a[0]); }
  toString() { return styleValueText(this); }
  static parse(property, text) { need(arguments, 2, 'parse', 'CSSStyleValue'); return parseStyleValues(property, text, 'parse')[0]; }
  static parseAll(property, text) { need(arguments, 2, 'parseAll', 'CSSStyleValue'); return parseStyleValues(property, text, 'parseAll'); }
}
expose('CSSStyleValue', CSSStyleValue);
/** A value that only has its text, and the property it is for. */
const opaqueValue = (property, text) => { const v = new CSSStyleValue(SECRET); typedState.set(v, { op: 'opaque', property, text }); return v; };

const rectify = (v) => {
  if (v instanceof CSSNumericValue) return v;
  return new CSSUnitValue(finite(v, 'a CSSNumericValue'), 'number');
};
const typeOfValue = (v) => typedOf(v).type;
/** Negative and inverse values without needless layers. */
const negated = (v) => {
  const s = typedOf(v);
  return s.op === 'negate' ? s.values[0] : s.op === 'unit' ? new CSSUnitValue(-s.value, s.unit) : new CSSMathNegate(v);
};
const inverted = (v) => {
  const s = typedOf(v);
  if (s.op === 'invert') return s.values[0];
  if (s.op === 'unit' && s.unit === 'number') {
    if (s.value === 0) throw new RangeError("Failed to execute 'div' on 'CSSNumericValue': Can't divide-by-zero");
    return new CSSUnitValue(1 / s.value, 'number');
  }
  return new CSSMathInvert(v);
};
const unnest = (op, values) => values.flatMap((v) => typedOf(v).op === op ? typedOf(v).values : [v]);
const allUnits = (values, unit) => values.every((v) => typedOf(v).op === 'unit' && (unit === undefined || typedOf(v).unit === unit));
class CSSNumericValue extends CSSStyleValue {
  add(...values) {
    values = unnest('sum', [this, ...values.map(rectify)]);
    const { unit } = typedOf(values[0]);
    if (allUnits(values, unit) && unit !== undefined) return new CSSUnitValue(values.reduce((a, v) => a + typedOf(v).value, 0), unit);
    return new CSSMathSum(...values);
  }
  sub(...values) { return this.add(...values.map((v) => negated(rectify(v)))); }
  mul(...values) {
    values = unnest('product', [this, ...values.map(rectify)]);
    if (allUnits(values)) {
      const others = values.filter((v) => typedOf(v).unit !== 'number');
      if (others.length <= 1) return new CSSUnitValue(values.reduce((a, v) => a * typedOf(v).value, 1), others.length ? typedOf(others[0]).unit : 'number');
    }
    return new CSSMathProduct(...values);
  }
  div(...values) { typedOf(this); return this.mul(...values.map((v) => inverted(rectify(v)))); }
  min(...values) {
    values = unnest('min', [this, ...values.map(rectify)]);
    const { unit } = typedOf(values[0]);
    return unit !== undefined && allUnits(values, unit) ? new CSSUnitValue(Math.min(...values.map((v) => typedOf(v).value)), unit) : new CSSMathMin(...values);
  }
  max(...values) {
    values = unnest('max', [this, ...values.map(rectify)]);
    const { unit } = typedOf(values[0]);
    return unit !== undefined && allUnits(values, unit) ? new CSSUnitValue(Math.max(...values.map((v) => typedOf(v).value)), unit) : new CSSMathMax(...values);
  }
  equals(...values) {
    const same = (a, b) => {
      const [x, y] = [typedOf(a), typedOf(b)];
      if (x.op !== y.op) return false;
      if (x.op === 'unit') return x.value === y.value && x.unit === y.unit;
      return x.values.length === y.values.length && x.values.every((v, i) => same(v, y.values[i]));
    };
    return values.map(rectify).every((v) => same(this, v));
  }
  to(unit) {
    typedOf(this);
    need(arguments, 1, 'to', 'CSSNumericValue');
    unit = `${unit}`;
    if (!UNIT_KINDS[lower(unit)]) throw error('SyntaxError', `Failed to execute 'to' on 'CSSNumericValue': Invalid unit: ${unit}`);
    const sum = sumOf(this), one = sum?.length === 1 ? unitOfSum(sum[0]) : null, out = one && convertUnit(one, unit);
    if (!out) throw new TypeError(`Failed to execute 'to' on 'CSSNumericValue': Cannot convert to ${unit}`);
    return out;
  }
  toSum(...units) {
    typedOf(this);
    units = units.map(String);
    for (const u of units) if (!UNIT_KINDS[lower(u)]) throw error('SyntaxError', `Failed to execute 'toSum' on 'CSSNumericValue': Invalid unit: ${u}`);
    const bad = () => new TypeError("Failed to execute 'toSum' on 'CSSNumericValue': Invalid value for conversion");
    let left = sumOf(this)?.map(unitOfSum);
    if (!left || left.includes(null)) throw bad();
    if (units.length === 0) return new CSSMathSum(...left.sort((a, b) => typedOf(a).unit < typedOf(b).unit ? -1 : 1));
    const out = units.map((u) => {
      let total = 0;
      left = left.filter((v) => { const c = convertUnit(v, u); if (c) total += typedOf(c).value; return !c; });
      return new CSSUnitValue(total, u);
    });
    if (left.length) throw bad();
    return new CSSMathSum(...out);
  }
  type() {
    const { type } = typedOf(this), out = {};
    for (const k of NUMERIC_BASES) if (type.of[k]) out[k] = type.of[k];
    if (type.hint !== null) out.percentHint = type.hint;
    return out;
  }
  static parse(text) {
    need(arguments, 1, 'parse', 'CSSNumericValue');
    const t = cssTokens(`${text}`), v = t && readNumeric(t);
    if (!v) throw error('SyntaxError', `Failed to execute 'parse' on 'CSSNumericValue': Invalid math expression`);
    return v;
  }
}
expose('CSSNumericValue', CSSNumericValue);

class CSSUnitValue extends CSSNumericValue {
  constructor(value, unit) {
    super(SECRET);
    need(arguments, 2, 'constructor', 'CSSUnitValue');
    value = finite(value, "the 'value' property"); unit = `${unit}`;
    if (!UNIT_KINDS[lower(unit)]) throw new TypeError(`Failed to construct 'CSSUnitValue': Invalid unit: ${unit}`);
    unit = lower(unit);
    typedState.set(this, { op: 'unit', value, unit, type: typeOfUnit(unit) });
  }
  get value() { return typedOf(this).value; } set value(v) { typedOf(this).value = finite(v, "the 'value' property on 'CSSUnitValue'"); }
  get unit() { return typedOf(this).unit; }
}
expose('CSSUnitValue', CSSUnitValue);

class CSSNumericArray {
  constructor(...a) { secret(a[0]); typedState.set(this, a[1]); return typedArray(this); }
  get length() { return typedOf(this).length; }
}
/** An object with numbered entries that live in its state. `convert` checks
 * what scripts store there; without one they cannot. */
function typedArray(o, listOf = typedOf, convert = null) {
  const at = (k) => typeof k === 'string' && String(k >>> 0) === k ? k >>> 0 : -1;
  const p = new Proxy(o, {
    get(t, k, self) { const i = at(k); return i >= 0 ? listOf(o)[i] : Reflect.get(t, k, self); },
    has(t, k) { const i = at(k); return i >= 0 ? i < listOf(o).length : Reflect.has(t, k); },
    set(t, k, v, self) {
      const i = at(k);
      if (i < 0) return Reflect.set(t, k, v, self);
      if (!convert) return false;
      v = convert(v);
      const l = listOf(o);
      if (i > l.length) throw new RangeError(`The index provided (${i}) is outside the range [0, ${l.length}].`);
      l[i] = v;
      return true;
    },
    ownKeys(t) { return [...listOf(o).keys()].map(String).concat(Reflect.ownKeys(t)); },
    getOwnPropertyDescriptor(t, k) {
      const i = at(k);
      return i >= 0 && i < listOf(o).length ? { value: listOf(o)[i], writable: !!convert, enumerable: true, configurable: true } : Reflect.getOwnPropertyDescriptor(t, k);
    },
  });
  typedState.set(p, typedState.get(o));
  return p;
}
const listLike = (c) => {
  for (const k of ['entries', 'keys', 'values', 'forEach']) Object.defineProperty(c.prototype, k, { value: Array.prototype[k], writable: true, enumerable: true, configurable: true });
  Object.defineProperty(c.prototype, Symbol.iterator, { value: Array.prototype.values, writable: true, configurable: true });
};
expose('CSSNumericArray', CSSNumericArray);
listLike(CSSNumericArray);

class CSSMathValue extends CSSNumericValue { get operator() { return typedOf(this).op; } }
expose('CSSMathValue', CSSMathValue);
/** Sets up a math value, whose arguments have to fit together. */
function setMath(o, op, args) {
  const values = args.map(rectify);
  if (values.length === 0) throw error('SyntaxError', `Failed to construct '${o.constructor.name}': Arguments can't be empty`);
  let type = typeOfValue(values[0]);
  if (op === 'invert') type = invertType(type);
  for (const v of values.slice(1)) type = type && (op === 'product' ? multiplyTypes : addTypes)(type, typeOfValue(v));
  if (!type) throw new TypeError(`Failed to construct '${o.constructor.name}': Incompatible types`);
  typedState.set(o, { op, values, type, array: null });
}
const mathArray = (o) => { const s = typedOf(o); return s.array ??= new CSSNumericArray(SECRET, s.values); };
class CSSMathSum extends CSSMathValue { constructor(...args) { super(SECRET); setMath(this, 'sum', args); } get values() { return mathArray(this); } }
class CSSMathProduct extends CSSMathValue { constructor(...args) { super(SECRET); setMath(this, 'product', args); } get values() { return mathArray(this); } }
class CSSMathMin extends CSSMathValue { constructor(...args) { super(SECRET); setMath(this, 'min', args); } get values() { return mathArray(this); } }
class CSSMathMax extends CSSMathValue { constructor(...args) { super(SECRET); setMath(this, 'max', args); } get values() { return mathArray(this); } }
class CSSMathNegate extends CSSMathValue {
  constructor(arg) { super(SECRET); need(arguments, 1, 'constructor', 'CSSMathNegate'); setMath(this, 'negate', [arg]); }
  get value() { return typedOf(this).values[0]; }
}
class CSSMathInvert extends CSSMathValue {
  constructor(arg) { super(SECRET); need(arguments, 1, 'constructor', 'CSSMathInvert'); setMath(this, 'invert', [arg]); }
  get value() { return typedOf(this).values[0]; }
}
class CSSMathClamp extends CSSMathValue {
  constructor(lower, value, upper) { super(SECRET); need(arguments, 3, 'constructor', 'CSSMathClamp'); setMath(this, 'clamp', [lower, value, upper]); }
  get lower() { return typedOf(this).values[0]; } get value() { return typedOf(this).values[1]; } get upper() { return typedOf(this).values[2]; }
}
for (const c of [CSSMathSum, CSSMathProduct, CSSMathMin, CSSMathMax, CSSMathNegate, CSSMathInvert, CSSMathClamp]) expose(c.name, c);

class CSSKeywordValue extends CSSStyleValue {
  constructor(value) { super(SECRET); need(arguments, 1, 'constructor', 'CSSKeywordValue'); typedState.set(this, { op: 'keyword', value: '' }); setKeyword(this, value, 'construct'); }
  get value() { return typedOf(this).value; } set value(v) { setKeyword(this, v); }
}
function setKeyword(o, v) {
  v = usv(v);
  if (v === '') throw new TypeError("Failed to set the 'value' property on 'CSSKeywordValue': CSSKeywordValue does not support empty strings");
  typedOf(o).value = v;
}
expose('CSSKeywordValue', CSSKeywordValue);

class CSSVariableReferenceValue {
  constructor(variable, fallback = null) {
    need(arguments, 1, 'constructor', 'CSSVariableReferenceValue');
    if (fallback !== null && fallback !== undefined && !(fallback instanceof CSSUnparsedValue)) throw new TypeError("Failed to construct 'CSSVariableReferenceValue': parameter 2 is not of type 'CSSUnparsedValue'.");
    typedState.set(this, { variable: '--', fallback: fallback ?? null });
    this.variable = variable;
  }
  get variable() { return typedOf(this).variable; }
  set variable(v) {
    v = usv(v);
    if (!v.startsWith('--') || v.length < 3) throw new TypeError('Invalid custom property name');
    typedOf(this).variable = v;
  }
  get fallback() { return typedOf(this).fallback; }
}
expose('CSSVariableReferenceValue', CSSVariableReferenceValue);
const unparsedPart = (v) => v instanceof CSSVariableReferenceValue ? v : usv(v);
class CSSUnparsedValue extends CSSStyleValue {
  constructor(members) {
    super(SECRET);
    need(arguments, 1, 'constructor', 'CSSUnparsedValue');
    typedState.set(this, { op: 'unparsed', values: sequence(members).map(unparsedPart) });
    return typedArray(this, (o) => typedOf(o).values, unparsedPart);
  }
  get length() { return typedOf(this).values.length; }
}
expose('CSSUnparsedValue', CSSUnparsedValue);
listLike(CSSUnparsedValue);

class CSSImageValue extends CSSStyleValue {}
expose('CSSImageValue', CSSImageValue);
const imageValue = (text) => { const v = new CSSImageValue(SECRET); typedState.set(v, { op: 'image', text }); return v; };

// ---- transforms

const asNumeric = (v, what, ...kinds) => {
  if (!(v instanceof CSSNumericValue)) throw new TypeError(`${what} is not of type 'CSSNumericValue'.`);
  if (!matchesKind(typeOfValue(v), ...kinds)) throw new TypeError(`Must pass ${kinds.join(' or ')} to ${what}`);
  return v;
};
const asNumber = (v, what) => asNumeric(rectify(v), what, 'number');
class CSSTransformComponent {
  constructor(key = 0) { secret(key); }
  get is2D() { return typedOf(this).is2D; } set is2D(v) { const s = typedOf(this); if (!s.fixed) s.is2D = !!v; }
  toMatrix() { return componentMatrix(this); }
  toString() { return componentText(this); }
}
expose('CSSTransformComponent', CSSTransformComponent);
/** Fields of a component, with what each may be. */
function componentFields(cls, fields) {
  for (const [k, check] of Object.entries(fields)) extend(cls.prototype, {
    get [k]() { return typedOf(this)[k]; },
    set [k](v) { typedOf(this)[k] = check(v, `${cls.name}.${k}`); },
  });
  return (o, values, rest) => {
    const s = { ...rest };
    for (const k in values) s[k] = fields[k](values[k], `${cls.name}.${k}`);
    typedState.set(o, s);
  };
}
const lengthPercent = (v, w) => asNumeric(v, w, 'length', 'percent'), onlyLength = (v, w) => asNumeric(v, w, 'length'), onlyAngle = (v, w) => asNumeric(v, w, 'angle');
class CSSTranslate extends CSSTransformComponent {
  constructor(x, y, z = undefined) { super(SECRET); need(arguments, 2, 'constructor', 'CSSTranslate'); initTranslate(this, { x, y, z: z === undefined ? new CSSUnitValue(0, 'px') : z }, { op: 'translate', is2D: z === undefined }); }
}
const initTranslate = componentFields(CSSTranslate, { x: lengthPercent, y: lengthPercent, z: onlyLength });
class CSSRotate extends CSSTransformComponent {
  constructor(first, ...rest) {
    super(SECRET);
    const a = arguments.length ? [first, ...rest] : [];
    if (a.length !== 1 && a.length < 4) throw new TypeError(`Failed to construct 'CSSRotate': ${a.length ? 'Valid arities are: [1, 4]' : '1 argument required'}, but ${a.length ? '' : 'only '}${a.length} ${a.length ? 'arguments provided' : 'present'}.`);
    const [x, y, z, angle] = a.length === 1 ? [0, 0, 1, a[0]] : a;
    initRotate(this, { x, y, z, angle }, { op: 'rotate', is2D: a.length === 1 });
  }
}
const initRotate = componentFields(CSSRotate, { x: asNumber, y: asNumber, z: asNumber, angle: onlyAngle });
class CSSScale extends CSSTransformComponent {
  constructor(x, y, z = undefined) { super(SECRET); need(arguments, 2, 'constructor', 'CSSScale'); initScale(this, { x, y, z: z === undefined ? 1 : z }, { op: 'scale', is2D: z === undefined }); }
}
const initScale = componentFields(CSSScale, { x: asNumber, y: asNumber, z: asNumber });
class CSSSkew extends CSSTransformComponent {
  constructor(ax, ay) { super(SECRET); need(arguments, 2, 'constructor', 'CSSSkew'); initSkew(this, { ax, ay }, { op: 'skew', is2D: true, fixed: true }); }
}
const initSkew = componentFields(CSSSkew, { ax: onlyAngle, ay: onlyAngle });
class CSSSkewX extends CSSTransformComponent { constructor(ax) { super(SECRET); need(arguments, 1, 'constructor', 'CSSSkewX'); initSkewX(this, { ax }, { op: 'skewX', is2D: true, fixed: true }); } }
const initSkewX = componentFields(CSSSkewX, { ax: onlyAngle });
class CSSSkewY extends CSSTransformComponent { constructor(ay) { super(SECRET); need(arguments, 1, 'constructor', 'CSSSkewY'); initSkewY(this, { ay }, { op: 'skewY', is2D: true, fixed: true }); } }
const initSkewY = componentFields(CSSSkewY, { ay: onlyAngle });
const perspectiveLength = (v, w) => {
  if (v instanceof CSSNumericValue) return onlyLength(v, w);
  if (!(v instanceof CSSKeywordValue)) v = new CSSKeywordValue(v);
  if (lower(v.value) !== 'none') throw new TypeError(`${w}: the only keyword is 'none'`);
  return v;
};
class CSSPerspective extends CSSTransformComponent { constructor(length) { super(SECRET); need(arguments, 1, 'constructor', 'CSSPerspective'); initPerspective(this, { length }, { op: 'perspective', is2D: false, fixed: true }); } }
const initPerspective = componentFields(CSSPerspective, { length: perspectiveLength });
const anyMatrix = (v, w) => { if (!(v instanceof DOMMatrixReadOnly)) throw new TypeError(`${w} is not of type 'DOMMatrix'.`); return v; };
class CSSMatrixComponent extends CSSTransformComponent {
  constructor(matrix, options = {}) { super(SECRET); const { is2D } = options ?? {}; need(arguments, 1, 'constructor', 'CSSMatrixComponent'); anyMatrix(matrix, 'parameter 1'); initMatrix(this, { matrix: DOMMatrix.fromMatrix(matrix) }, { op: 'matrix', is2D: is2D === undefined ? matrix.is2D : !!is2D }); }
}
const initMatrix = componentFields(CSSMatrixComponent, { matrix: anyMatrix });
for (const c of [CSSTranslate, CSSRotate, CSSScale, CSSSkew, CSSSkewX, CSSSkewY, CSSPerspective, CSSMatrixComponent]) expose(c.name, c);

const componentText = (c) => {
  const s = typedOf(c), t = (k) => styleValueText(s[k]);
  switch (s.op) {
    case 'translate': return s.is2D ? `translate(${t('x')}, ${t('y')})` : `translate3d(${t('x')}, ${t('y')}, ${t('z')})`;
    case 'rotate': return s.is2D ? `rotate(${t('angle')})` : `rotate3d(${t('x')}, ${t('y')}, ${t('z')}, ${t('angle')})`;
    case 'scale': return s.is2D ? `scale(${t('x')}, ${t('y')})` : `scale3d(${t('x')}, ${t('y')}, ${t('z')})`;
    case 'skew': return typedOf(s.ay).op === 'unit' && typedOf(s.ay).value === 0 ? `skew(${t('ax')})` : `skew(${t('ax')}, ${t('ay')})`;
    case 'skewX': return `skewX(${t('ax')})`;
    case 'skewY': return `skewY(${t('ay')})`;
    case 'perspective': {
      const l = typedOf(s.length);
      return `perspective(${l.op === 'keyword' ? 'none' : l.op === 'unit' && l.value < 0 ? `calc(${t('length')})` : t('length')})`;
    }
    default: {
      const m = s.matrix;
      if (s.is2D) return `matrix(${[m.a, m.b, m.c, m.d, m.e, m.f].map(numberText).join(', ')})`;
      return `matrix3d(${[...m.toFloat64Array()].map(numberText).join(', ')})`;
    }
  }
};
const componentMatrix = (c) => {
  const s = typedOf(c), n = (k, unit) => s[k].to(unit).value, m = new DOMMatrix();
  switch (s.op) {
    case 'translate': return s.is2D ? m.translate(n('x', 'px'), n('y', 'px')) : m.translate(n('x', 'px'), n('y', 'px'), n('z', 'px'));
    case 'rotate': return s.is2D ? m.rotate(n('angle', 'deg')) : m.rotateAxisAngle(n('x', 'number'), n('y', 'number'), n('z', 'number'), n('angle', 'deg'));
    case 'scale': return s.is2D ? m.scale(n('x', 'number'), n('y', 'number')) : m.scale(n('x', 'number'), n('y', 'number'), n('z', 'number'));
    case 'skew': { const tan = (k) => Math.tan(n(k, 'rad')); return new DOMMatrix([1, tan('ay'), tan('ax'), 1, 0, 0]); }
    case 'skewX': return m.skewX(n('ax', 'deg'));
    case 'skewY': return m.skewY(n('ay', 'deg'));
    case 'perspective': {
      const out = new DOMMatrix([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
      if (s.length instanceof CSSNumericValue) { const d = n('length', 'px'); if (d < 0) throw new TypeError('Perspective is negative'); out.m34 = d === 0 ? 0 : -1 / Math.max(d, 1); }
      return out;
    }
    default: {
      const { matrix: x } = s;
      return s.is2D ? new DOMMatrix([x.m11, x.m12, x.m21, x.m22, x.m41, x.m42]) : DOMMatrix.fromMatrix(x);
    }
  }
};
const asComponent = (v) => { if (!(v instanceof CSSTransformComponent)) throw new TypeError("The value is not of type 'CSSTransformComponent'."); return v; };
class CSSTransformValue extends CSSStyleValue {
  constructor(transforms) {
    super(SECRET);
    need(arguments, 1, 'constructor', 'CSSTransformValue');
    const values = sequence(transforms).map(asComponent);
    if (values.length === 0) throw new TypeError("Failed to construct 'CSSTransformValue': CSSTransformValue must have at least one component");
    typedState.set(this, { op: 'transform', values });
    return typedArray(this, (o) => typedOf(o).values, asComponent);
  }
  get length() { return typedOf(this).values.length; }
  get is2D() { return typedOf(this).values.every((c) => c.is2D); }
  toMatrix() { return typedOf(this).values.reduce((m, c) => m.multiply(c.toMatrix()), new DOMMatrix()); }
}
expose('CSSTransformValue', CSSTransformValue);
listLike(CSSTransformValue);

// ---- text

/** `nested` values need no `calc()`, and `bare` ones no parentheses either. */
function mathText(v, nested = false, bare = false) {
  const s = typedOf(v);
  if (s.op === 'unit') return numberText(s.value) + unitText(s.unit);
  if (s.op === 'min' || s.op === 'max' || s.op === 'clamp') return `${s.op}(${s.values.map((x) => mathText(x, true, true)).join(', ')})`;
  const inner = (x) => mathText(x, true);
  let out;
  if (s.op === 'negate') out = `-${inner(s.values[0])}`;
  else if (s.op === 'invert') out = `1 / ${inner(s.values[0])}`;
  else {
    const [other, plus, minus] = s.op === 'sum' ? ['negate', ' + ', ' - '] : ['invert', ' * ', ' / '];
    out = s.values.map((x, i) => i === 0 ? inner(x) : typedOf(x).op === other ? minus + inner(typedOf(x).values[0]) : plus + inner(x)).join('');
  }
  return bare ? out : nested ? `(${out})` : `calc(${out})`;
}
function styleValueText(v) {
  const s = typedOf(v);
  switch (s.op) {
    case 'opaque': case 'image': return s.text;
    case 'keyword': return N.cssEscape(s.value);
    case 'unparsed': return s.values.map((p, i, all) => {
      if (typeof p !== 'string') return `var(${p.variable}${p.fallback === null ? '' : `,${styleValueText(p.fallback)}`})`;
      // What was apart stays apart.
      return typeof all[i - 1] === 'string' ? `/**/${p}` : p;
    }).join('');
    case 'transform': return s.values.map(componentText).join(' ');
    default: return mathText(v);
  }
}

// ---- reading

/** Splits text into tokens, with functions and blocks as nested ones. Null if
 * it is not well-formed. */
function cssTokens(text) {
  const re = /\/\*[^]*?\*\/|\s+|"(?:\\[^]|[^"\\\n])*"|'(?:\\[^]|[^'\\\n])*'|(url)\(\s*(?!["'\s])(?:\\[^]|[^\\)"'(])*\)|([+-]?(?:\d+\.\d+|\d+|\.\d+)(?:e[+-]?\d+)?)(%|(?:-?(?:[a-z_\u0080-\uffff]|\\[^\n])|--)(?:[\w\u0080-\uffff-]|\\[^\n])*)?|((?:-?(?:[a-z_\u0080-\uffff]|\\[^\n])|--)(?:[\w\u0080-\uffff-]|\\[^\n])*)(\()?|[^]/giy;
  const root = [], stack = [root];
  let m;
  while (re.lastIndex < text.length && (m = re.exec(text))) {
    const [raw, url, number, unit, name, opens] = m, l = stack.at(-1);
    if (raw.startsWith('/*')) l.push({ t: 'comment', raw });
    else if (/^\s/.test(raw)) l.push({ t: 'space', raw: ' ' });
    else if (url) l.push({ t: 'url', raw });
    else if (number !== undefined) l.push({ t: 'number', raw, value: Number(number), unit: unit === undefined ? 'number' : unit === '%' ? 'percent' : unit, signed: /^[+-]/.test(number) });
    else if (name !== undefined && opens) { const f = { t: 'function', name, raw, items: [], close: ')' }; l.push(f); stack.push(f.items); f.parent = f; }
    else if (name !== undefined) l.push({ t: 'ident', raw, name });
    else if ('([{'.includes(raw)) { const f = { t: 'block', raw, items: [], close: { '(': ')', '[': ']', '{': '}' }[raw] }; l.push(f); stack.push(f.items); }
    else if (')]}'.includes(raw)) { if (stack.length === 1) return null; stack.pop(); if (stack.at(-1).at(-1).close !== raw) return null; }
    else l.push({ t: raw[0] === '"' || raw[0] === "'" ? 'string' : 'delim', raw });
  }
  return root;
}
const tokenText = (l) => l.map((t) => t.items ? t.raw + tokenText(t.items) + t.close : t.raw).join('');
const solid = (l) => l.filter((t) => t.t !== 'space' && t.t !== 'comment');
const splitTokens = (l, sep) => { const out = [[]]; for (const t of l) if (t.t === 'delim' && t.raw === sep) out.push([]); else out.at(-1).push(t); return out; };
const MATH_FUNCTIONS = new Set(['calc', 'min', 'max', 'clamp', '-webkit-calc']);
/** A number, a quantity or a calculation, or null. */
function readNumeric(tokens) {
  const l = solid(tokens);
  if (l.length !== 1) return null;
  try { return readNumericToken(l[0], true); } catch (e) { return null; }
}
function readNumericToken(t, top) {
  if (t.t === 'number') return UNIT_KINDS[lower(t.unit)] ? new CSSUnitValue(t.value, t.unit) : null;
  if (t.t === 'block' && t.raw === '(' && !top) return readSum(t.items);
  if (t.t === 'ident' && !top) {
    const v = { e: Math.E, pi: Math.PI }[lower(t.name)];
    return v === undefined ? null : new CSSUnitValue(v, 'number');
  }
  const name = t.t === 'function' ? lower(t.name) : '';
  if (!MATH_FUNCTIONS.has(name)) return null;
  if (name.endsWith('calc')) {
    const v = readSum(t.items);
    return v && top && typedOf(v).op === 'unit' ? new CSSMathSum(v) : v;
  }
  const args = splitTokens(t.items, ',').map(readSum);
  if (args.includes(null) || name === 'clamp' && args.length !== 3) return null;
  return new { min: CSSMathMin, max: CSSMathMax, clamp: CSSMathClamp }[name](...args);
}
function readSum(tokens) {
  // The signs need space around them.
  const parts = [];
  let now = [], sign = 1;
  tokens = tokens.filter((t) => t.t !== 'comment');
  tokens.forEach((t, i) => {
    if (t.t === 'delim' && (t.raw === '+' || t.raw === '-') && tokens[i - 1]?.t === 'space' && tokens[i + 1]?.t === 'space') { parts.push([sign, now]); now = []; sign = t.raw === '-' ? -1 : 1; } else now.push(t);
  });
  parts.push([sign, now]);
  const values = [];
  for (const [sign, l] of parts) {
    const v = readProduct(solid(l));
    if (!v) return null;
    values.push(sign < 0 ? new CSSMathNegate(v) : v);
  }
  return values.length === 1 ? values[0] : new CSSMathSum(...values);
}
function readProduct(l) {
  const values = [];
  for (let i = 0; i < l.length; i += 2) {
    const v = readNumericToken(l[i], false);
    if (!v) return null;
    const by = i ? l[i - 1] : null;
    if (by && (by.t !== 'delim' || by.raw !== '*' && by.raw !== '/')) return null;
    values.push(by?.raw === '/' ? new CSSMathInvert(v) : v);
  }
  if (l.length % 2 === 0) return null;
  return values.length === 1 ? values[0] : new CSSMathProduct(...values);
}

const hasVariables = (l) => l.some((t) => t.t === 'function' && (lower(t.name) === 'var' || hasVariables(t.items)) || t.t === 'block' && hasVariables(t.items));
/** Text with `var()` as objects. */
function readUnparsed(tokens) {
  const parts = [];
  let text = '';
  const walk = (l) => {
    for (const t of l) {
      if (t.t === 'function' && lower(t.name) === 'var') {
        if (text) parts.push(text);
        text = '';
        const comma = t.items.findIndex((x) => x.t === 'delim' && x.raw === ','), name = solid(comma < 0 ? t.items : t.items.slice(0, comma))[0]?.raw ?? '--x';
        parts.push(new CSSVariableReferenceValue(name, comma < 0 ? null : readUnparsed(t.items.slice(comma + 1))));
      } else if (t.items) { text += t.raw; walk(t.items); text += t.close; } else text += t.raw;
    }
  };
  walk(tokens);
  if (text) parts.push(text);
  return new CSSUnparsedValue(parts);
}

function readTransform(tokens) {
  const out = [];
  for (const f of solid(tokens)) {
    if (f.t !== 'function') return null;
    const a = splitTokens(f.items, ',').map((l) => readNumeric(l) ?? (solid(l).length === 1 && solid(l)[0].t === 'ident' ? new CSSKeywordValue(solid(l)[0].name) : null));
    if (a.includes(null)) return null;
    const px = () => new CSSUnitValue(0, 'px'), deg = () => new CSSUnitValue(0, 'deg'), length = (v) => typedOf(v).unit === 'number' && typedOf(v).value === 0 ? px() : v;
    const numbers = () => a.map((v) => v.to('number').value);
    const make = {
      translate: () => new CSSTranslate(length(a[0]), a[1] ? length(a[1]) : px()), translatex: () => new CSSTranslate(length(a[0]), px()), translatey: () => new CSSTranslate(px(), length(a[0])),
      translatez: () => new CSSTranslate(px(), px(), length(a[0])), translate3d: () => new CSSTranslate(...a.map(length)),
      rotate: () => new CSSRotate(a[0]), rotatex: () => new CSSRotate(1, 0, 0, a[0]), rotatey: () => new CSSRotate(0, 1, 0, a[0]), rotatez: () => new CSSRotate(0, 0, 1, a[0]), rotate3d: () => new CSSRotate(...a),
      scale: () => new CSSScale(a[0], a[1] ?? a[0]), scalex: () => new CSSScale(a[0], 1), scaley: () => new CSSScale(1, a[0]), scalez: () => new CSSScale(1, 1, a[0]), scale3d: () => new CSSScale(...a),
      skew: () => new CSSSkew(a[0], a[1] ?? deg()), skewx: () => new CSSSkewX(a[0]), skewy: () => new CSSSkewY(a[0]), perspective: () => new CSSPerspective(length(a[0])),
      matrix: () => new CSSMatrixComponent(new DOMMatrixReadOnly(numbers())), matrix3d: () => new CSSMatrixComponent(new DOMMatrixReadOnly(numbers())),
    }[lower(f.name)];
    if (!make) return null;
    try { out.push(make()); } catch (e) { return null; }
  }
  return out.length ? new CSSTransformValue(out) : null;
}

// ---- properties

const LISTED_PROPERTIES = /^(-webkit-)?(animation-(delay|direction|duration|fill-mode|iteration-count|name|play-state|timing-function|composition|timeline|range-start|range-end)|transition-(delay|duration|property|timing-function|behavior)|background-(attachment|blend-mode|clip|image|origin|position-x|position-y|position|repeat|size)|mask-(clip|composite|image|mode|origin|position|repeat|size)|box-shadow|text-shadow|font-family|will-change|cursor|(scroll|view)-timeline-(name|axis)|offset-rotate|stroke-dasharray|contain|content|counter-increment|counter-reset|counter-set)$/;
const COLOR_PROPERTIES = /(^|-)(color|fill|stroke)$/;
const WIDE_KEYWORDS = /^(initial|inherit|unset|revert|revert-layer|revert-rule)$/i;
/** Properties whose computed values are not taken apart. */
const WHOLE_PROPERTIES = /^(column-rule-(width|style)|border-image-(width|outset|slice|repeat))$/;
/** Nor are any values of these. */
const CLOSED_PROPERTIES = /^(font-family|font-variant|marker|transition|will-change)$/;
const GRID_LINES = /^grid-(row|column)-(start|end)$/;
/** One value of a property as an object. */
function readStyleValue(property, text) {
  if (CLOSED_PROPERTIES.test(property) && !WIDE_KEYWORDS.test(text) && !/^auto$/i.test(text) && !text.includes('var(') || GRID_LINES.test(property) && /^-?\d+$/.test(text)) return opaqueValue(property, text);
  // A size without a height is just its width.
  if (/^(background|(-webkit-)?mask)-size$/.test(property)) text = text.replace(/ auto$/, '');
  const tokens = cssTokens(text) ?? [], l = solid(tokens);
  if (property.startsWith('--') || hasVariables(tokens)) return readUnparsed(tokens);
  if (l.length !== 1) {
    const v = property === 'transform' ? readTransform(tokens) : null;
    return v ?? opaqueValue(property, text);
  }
  const [t] = l;
  if (t.t === 'ident') {
    if (WIDE_KEYWORDS.test(t.name)) return new CSSKeywordValue(t.name);
    if (N.isShorthand(property) && !/-(block|inline)$/.test(property) || COLOR_PROPERTIES.test(property) && !/^(currentcolor|auto|none|context-fill|context-stroke)$/i.test(t.name) && N.supports('color', t.name)) return opaqueValue(property, text);
    if (property === 'transition-property' && lower(t.name) !== 'none') return opaqueValue(property, text);
    return new CSSKeywordValue(t.name);
  }
  if (N.isShorthand(property) && !/-(block|inline)$/.test(property)) return opaqueValue(property, text);
  if (property === 'transform') return readTransform(tokens) ?? opaqueValue(property, text);
  if (t.t === 'url' || t.t === 'function' && lower(t.name) === 'url') return N.supports('background-image', text) && /image|content/.test(property) ? imageValue(text) : opaqueValue(property, text);
  return readNumeric(tokens) ?? opaqueValue(property, text);
}
function styleValuesOf(property, text) {
  const tokens = cssTokens(text) ?? [];
  if (property.startsWith('--') || hasVariables(tokens) || !LISTED_PROPERTIES.test(property)) return [readStyleValue(property, text)];
  if (/^(transition|will-change)$/.test(property) && text.includes(',')) return [opaqueValue(property, text)];
  return splitTokens(tokens, ',').map((l) => readStyleValue(property, tokenText(l).trim()));
}
const cssName = (name) => (name = `${name}`, name.startsWith('--') ? name : lower(name));
const isProperty = (name) => name.startsWith('--') ? name.length > 2 : name !== '' && N.supports(name, 'initial');
/** What a value looks like once it is parsed; empty if it is not valid. */
const canonicalText = (property, text) => { const s = N.newStyle('', () => {}); s.setProperty(property, text); return s.getPropertyValue(property) || (property.startsWith('--') ? ' ' : ''); };
function parseStyleValues(property, text, what) {
  property = cssName(property); text = `${text}`;
  if (!isProperty(property)) throw new TypeError(`Failed to execute '${what}' on 'CSSStyleValue': Invalid property name`);
  const clean = text === '' ? '' : canonicalText(property, text);
  if (clean === '') throw new TypeError(`Failed to execute '${what}' on 'CSSStyleValue': The value provided ('${text}') could not be parsed as a '${property}'.`);
  return styleValuesOf(property, property.startsWith('--') || hasVariables(cssTokens(text) ?? []) ? text : clean);
}

/** What a map is about: `text(name)` is the value of a property. */
const mapSources = new WeakMap();
const typed_sourceOf = (o) => { const s = mapSources.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
class StylePropertyMapReadOnly {
  constructor(key = 0, source) { secret(key); mapSources.set(this, source); }
  get(property) { need(arguments, 1, 'get', 'StylePropertyMapReadOnly'); return this.getAll(property)[0]; }
  getAll(property) {
    need(arguments, 1, 'getAll', 'StylePropertyMapReadOnly');
    property = cssName(property);
    if (!isProperty(property)) throw new TypeError(`Failed to execute 'getAll' on 'StylePropertyMapReadOnly': Invalid propertyName: ${property}`);
    const s = typed_sourceOf(this), text = s.text(property);
    return text === '' || text === null ? [] : s.items?.(property) ?? styleValuesOf(property, text);
  }
  has(property) {
    need(arguments, 1, 'has', 'StylePropertyMapReadOnly');
    property = cssName(property);
    if (!isProperty(property)) throw new TypeError(`Failed to execute 'has' on 'StylePropertyMapReadOnly': Invalid propertyName: ${property}`);
    const text = typed_sourceOf(this).text(property);
    return text !== '' && text !== null;
  }
  get size() { return typed_sourceOf(this).names().length; }
}
expose('StylePropertyMapReadOnly', StylePropertyMapReadOnly);
const nameRank = (n) => n.startsWith('--') ? 2 : n.startsWith('-') ? 1 : 0;
pairs(StylePropertyMapReadOnly, 'StylePropertyMap', (o) => {
  const s = typed_sourceOf(o);
  return s.names().sort((a, b) => nameRank(a) - nameRank(b) || (a < b ? -1 : a > b ? 1 : 0)).map((n) => [n, s.items?.(n) ?? styleValuesOf(n, s.text(n))]);
}, true);
/** The computed value of a property with a type. */
function customItems(e, name) {
  if (WHOLE_PROPERTIES.test(name)) return [opaqueValue(name, N.computedValue(e, name))];
  const l = name.startsWith('--') ? N.customItems(e, name) : null;
  if (l === null) return null;
  const like = { image: 'background-image', ident: 'float', number: 'width', transform: 'transform' }[l[0]];
  return l.slice(1).map((text) => {
    if (l[0] === 'ident') return new CSSKeywordValue(solid(cssTokens(text))[0].name);
    return like ? readStyleValue(like, text) : opaqueValue(name, text);
  });
}
/** The text for a property that a script gives a value, or an error. */
function valueForProperty(property, v, what) {
  const bad = (m = 'Invalid type for property') => new TypeError(`Failed to execute '${what}' on 'StylePropertyMap': ${m}`);
  if (!(v instanceof CSSStyleValue)) {
    v = `${v}`;
    if (!N.supports(property, v) && !(property.startsWith('--') && v.trim() === '')) throw bad();
    return v;
  }
  const s = typedOf(v), text = styleValueText(v), custom = property.startsWith('--');
  if (s.op === 'opaque' && s.property !== property) throw bad();
  if (custom && s.op !== 'unparsed') throw bad();
  if (s.op === 'unparsed') return text;
  if (property === 'all' && !/^[-\w]+$/.test(text)) throw bad();
  if (s.type) {
    if (N.isShorthand(property) && !/-(block|inline)$/.test(property) || /^border-(block|inline)(-start|-end)?$/.test(property) || GRID_LINES.test(property)) throw bad();
    // A plain zero counts as a length only where other numbers do.
    const probe = s.op === 'unit' && s.unit === 'number' && s.value === 0 ? '1' : text;
    if (N.supports(property, probe)) return text;
    const calc = s.op === 'unit' ? `calc(${text})` : text;
    if (s.op === 'unit' && s.unit !== 'fr' && N.supports(property, calc)) return calc;
    throw bad();
  }
  if (!N.supports(property, text)) throw bad();
  return text;
}
class StylePropertyMap extends StylePropertyMapReadOnly {
  set(property, ...values) {
    need(arguments, 1, 'set', 'StylePropertyMap');
    property = cssName(property);
    if (!isProperty(property)) throw new TypeError(`Failed to execute 'set' on 'StylePropertyMap': Invalid propertyName: ${property}`);
    const whole = (v) => v instanceof CSSStyleValue ? typedOf(v).op === 'unparsed' : hasVariables(cssTokens(`${v}`) ?? []);
    if (values.length === 0 || values.length > 1 && (!LISTED_PROPERTIES.test(property) || values.some(whole))) throw new TypeError("Failed to execute 'set' on 'StylePropertyMap': Invalid type for property");
    typed_sourceOf(this).set(property, values.map((v) => valueForProperty(property, v, 'set')).join(', '));
  }
  append(property, ...values) {
    need(arguments, 1, 'append', 'StylePropertyMap');
    property = cssName(property);
    if (!isProperty(property)) throw new TypeError(`Failed to execute 'append' on 'StylePropertyMap': Invalid propertyName: ${property}`);
    if (!LISTED_PROPERTIES.test(property)) throw new TypeError("Failed to execute 'append' on 'StylePropertyMap': Property does not support multiple values");
    const source = typed_sourceOf(this), old = source.text(property);
    if (values.some((v) => v instanceof CSSUnparsedValue) || old && hasVariables(cssTokens(old) ?? [])) throw new TypeError("Failed to execute 'append' on 'StylePropertyMap': Cannot append to a list containing a variable reference");
    source.set(property, [...old ? [old] : [], ...values.map((v) => valueForProperty(property, v, 'append'))].join(', '));
  }
  delete(property) {
    need(arguments, 1, 'delete', 'StylePropertyMap');
    property = cssName(property);
    if (!isProperty(property)) throw new TypeError(`Failed to execute 'delete' on 'StylePropertyMap': Invalid propertyName: ${property}`);
    typed_sourceOf(this).remove(property);
  }
  clear() { typed_sourceOf(this).clear(); }
}
expose('StylePropertyMap', StylePropertyMap);
const styleMaps = new WeakMap();
/** The map of the declarations of an element or a rule. */
function declaredMap(o) {
  let m = styleMaps.get(o);
  if (!m) styleMaps.set(o, m = new StylePropertyMap(SECRET, {
    text: (n) => o.style.getPropertyValue(n), names: () => [...o.style],
    set: (n, v) => o.style.setProperty(n, v), remove: (n) => { o.style.removeProperty(n); }, clear: () => { o.style.cssText = ''; },
  }));
  return m;
}
const computedMaps = new WeakMap();
function computedMap(e) {
  let m = computedMaps.get(e);
  if (!m) computedMaps.set(e, m = new StylePropertyMapReadOnly(SECRET, { text: (n) => N.computedValue(e, n), names: () => [...global.getComputedStyle(e)], items: (n) => customItems(e, n) }));
  return m;
}
