// ---- points and matrices -------------------------------------------------

const val = (v, d = 0) => v === undefined ? d : Number(v);
const pointData = new WeakMap();
// Points and matrices that stand for part of something else tell it when they change.
const watched = new WeakMap();
const watch = (o, f) => { if (f) watched.set(o, f); else watched.delete(o); };
const numeric = (cls, data, names, writable) => {
  const members = {};
  names.forEach((n, i) => Object.defineProperty(members, n, {
    get() { const d = data.get(this); if (!d) throw new TypeError('Illegal invocation'); return d[i]; },
    set: writable ? function (v) { const d = data.get(this); if (!d) throw new TypeError('Illegal invocation'); d[i] = Number(v); watched.get(this)?.(this); } : undefined, enumerable: true, configurable: true,
  }));
  extend(cls.prototype, members);
};
const pointFrom = (cls, p, what) => { p = dictionary(p, `Failed to execute '${what}' on '${cls.name}'`); return new cls(val(p.x), val(p.y), val(p.z), val(p.w, 1)); };
class DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { pointData.set(this, [Number(x), Number(y), Number(z), Number(w)]); }
  static fromPoint(p = {}) { return pointFrom(DOMPointReadOnly, p, 'fromPoint'); }
  matrixTransform(m = {}) { if (!pointData.has(this)) throw new TypeError('Illegal invocation'); return DOMMatrixReadOnly.fromMatrix(m).transformPoint(this); }
  toJSON() { const [x, y, z, w] = pointData.get(this); return { x, y, z, w }; }
}
numeric(DOMPointReadOnly, pointData, ['x', 'y', 'z', 'w'], false);
expose('DOMPointReadOnly', DOMPointReadOnly);
class DOMPoint extends DOMPointReadOnly { static fromPoint(p = {}) { return pointFrom(DOMPoint, p, 'fromPoint'); } }
numeric(DOMPoint, pointData, ['x', 'y', 'z', 'w'], true);
expose('DOMPoint', DOMPoint, { alias: ['SVGPoint'] });
const quadData = new WeakMap();
class DOMQuad {
  constructor(p1 = {}, p2 = {}, p3 = {}, p4 = {}) { quadData.set(this, [p1, p2, p3, p4].map((p) => pointFrom(DOMPoint, p, 'constructor'))); }
  static fromRect({ x = 0, y = 0, width = 0, height = 0 } = {}) { return new DOMQuad({ x, y }, { x: x + width, y }, { x: x + width, y: y + height }, { x, y: y + height }); }
  static fromQuad({ p1, p2, p3, p4 } = {}) { return new DOMQuad(p1, p2, p3, p4); }
  get p1() { return quadData.get(this)[0]; } get p2() { return quadData.get(this)[1]; } get p3() { return quadData.get(this)[2]; } get p4() { return quadData.get(this)[3]; }
  getBounds() { const l = quadData.get(this), xs = l.map((p) => p.x), ys = l.map((p) => p.y), x = Math.min(...xs), y = Math.min(...ys); return new global.DOMRect(x, y, Math.max(...xs) - x, Math.max(...ys) - y); }
  toJSON() { if (!quadData.has(this)) throw new TypeError('Illegal invocation'); return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
}
expose('DOMQuad', DOMQuad);

// Matrices are kept by columns, like their members m11, m12, …
const IDENTITY = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
const flat = ([a, b, c, d, e, f]) => [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1];
function product(a, b) {
  const o = new Array(16);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) o[c * 4 + r] = a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3];
  return o;
}
const isFlat = (m) => m[2] === 0 && m[3] === 0 && m[6] === 0 && m[7] === 0 && m[8] === 0 && m[9] === 0 && m[10] === 1 && m[11] === 0 && m[14] === 0 && m[15] === 1;
function rotation(x, y, z, degrees) {
  const l = Math.hypot(x, y, z);
  if (!l) return IDENTITY;
  x /= l; y /= l; z /= l;
  if (!x && !y) { const a = degrees * z * Math.PI / 180, s = Math.sin(a), c = Math.cos(a); return flat([c, s, -s, c, 0, 0]); }
  const a = degrees * Math.PI / 180, s = Math.sin(a), c = Math.cos(a), t = 1 - c;
  return [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0, t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0, t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0, 0, 0, 0, 1];
}
function inverse(m) {
  // Those in the plane need no more than a division, which keeps them exact.
  if (isFlat(m)) {
    const [a, b, , , c, d] = m, e = m[12], f = m[13], k = a * d - b * c;
    if (!k || !isFinite(k)) return null;
    return flat([d / k, -b / k, -c / k, a / k, (c * f - d * e) / k, (b * e - a * f) / k].map((v) => v + 0));
  }
  // Gauss-Jordan elimination with pivoting.
  const a = [0, 1, 2, 3].map((r) => [m[r], m[4 + r], m[8 + r], m[12 + r], ...[0, 1, 2, 3].map((c) => +(c === r))]);
  for (let c = 0; c < 4; c++) {
    let p = c;
    for (let r = c + 1; r < 4; r++) if (Math.abs(a[r][c]) > Math.abs(a[p][c])) p = r;
    if (!a[p][c] || !isFinite(a[p][c])) return null;
    [a[c], a[p]] = [a[p], a[c]];
    const k = a[c][c];
    for (let i = 0; i < 8; i++) a[c][i] /= k;
    for (let r = 0; r < 4; r++) if (r !== c && a[r][c]) { const f = a[r][c]; for (let i = 0; i < 8; i++) a[r][i] -= f * a[c][i]; }
  }
  const o = [];
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) o.push(a[r][4 + c]);
  return o;
}
const matrixData = new WeakMap();
const NAMES16 = ['m11', 'm12', 'm13', 'm14', 'm21', 'm22', 'm23', 'm24', 'm31', 'm32', 'm33', 'm34', 'm41', 'm42', 'm43', 'm44'];
const FLAT = { a: 0, b: 1, c: 4, d: 5, e: 12, f: 13 };
function matrixFrom(v) {
  if (v === undefined) return [IDENTITY.slice(), true];
  if (v === null || typeof v !== 'object' && !callable(v) || !v[Symbol.iterator]) {
    if (!isWindow()) throw new TypeError("Failed to construct 'DOMMatrix': String arguments are not supported in workers.");
    if (`${v}` === '') return [IDENTITY.slice(), true];
    const l = N.parseTransform(`${v}`);
    if (!l) throw error('SyntaxError', `Failed to construct 'DOMMatrix': Failed to parse '${v}'.`);
    return l.length === 6 ? [flat(l), !/3d\(|(translate|scale)z\(|rotate[xy]\(|perspective\(/i.test(`${v}`)] : [l, false];
  }
  const l = [...v].map(Number);
  if (l.length === 6) return [flat(l), true];
  if (l.length === 16) return [l, false];
  throw new TypeError(`Failed to construct 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.`);
}
function matrixLike(o = {}) {
  if (o instanceof DOMMatrixReadOnly) { const d = matrixData.get(o); return [d.m.slice(), d.flat]; }
  const m = IDENTITY.slice();
  o ??= {};
  NAMES16.forEach((n, i) => { if (o[n] !== undefined) m[i] = Number(o[n]); });
  for (const k in FLAT) if (o[k] !== undefined) {
    const n = NAMES16[FLAT[k]];
    if (o[n] !== undefined && !Object.is(Number(o[n]) + 0, Number(o[k]) + 0)) throw new TypeError(`Failed to read the '${n}' property: The '${k}' property should equal the '${n}' property.`);
    m[FLAT[k]] = Number(o[k]);
  }
  const f = isFlat(m);
  if (o.is2D === true && !f) throw new TypeError("Failed to execute 'fromMatrix': The is2D member is set to true but the input matrix is a 3d matrix.");
  return [m, o.is2D === undefined ? f : !!o.is2D];
}
const newMatrix = (m, f) => { const o = new DOMMatrix(); matrixData.set(o, { m, flat: f }); return o; };
const matrixOfClass = (cls, [m, f]) => { const r = new cls(); matrixData.set(r, { m, flat: f }); return r; };
const matrixOfArray = (cls, kind, a) => {
  if (!(a instanceof global[kind])) throw new TypeError(`Failed to execute 'from${kind}' on '${cls.name}': parameter 1 is not of type '${kind}'.`);
  return new cls(a);
};
class DOMMatrixReadOnly {
  constructor(v = undefined) { const [m, f] = matrixFrom(v); matrixData.set(this, { m, flat: f }); }
  static fromMatrix(o = {}) { return matrixOfClass(DOMMatrixReadOnly, matrixLike(o)); }
  static fromFloat32Array(a) { return matrixOfArray(DOMMatrixReadOnly, 'Float32Array', a); }
  static fromFloat64Array(a) { return matrixOfArray(DOMMatrixReadOnly, 'Float64Array', a); }
  get is2D() { return matrixData.get(this).flat; }
  get isIdentity() { return matrixData.get(this).m.every((v, i) => v === IDENTITY[i]); }
  #apply(m, f = true) { const d = matrixData.get(this); return newMatrix(product(d.m, m), d.flat && f); }
  translate(x = 0, y = 0, z = 0) { return this.#apply([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, Number(x), Number(y), Number(z), 1], !z); }
  scale(x = 1, y = x, z = 1, ox = 0, oy = 0, oz = 0) {
    return newMatrix(...parts(this)).translateSelf(ox, oy, oz).multiplySelf({ m11: Number(x), m22: Number(y), m33: Number(z), is2D: Number(z) === 1 }).translateSelf(-ox, -oy, -oz);
  }
  scale3d(s = 1, ox = 0, oy = 0, oz = 0) { return this.scale(s, s, s, ox, oy, oz); }
  scaleNonUniform(x = 1, y = 1) { return this.scale(x, y); }
  rotate(x = 0, y = undefined, z = undefined) {
    if (y === undefined && z === undefined) { z = x; x = 0; y = 0; }
    y = val(y); z = val(z); x = Number(x);
    const d = matrixData.get(this);
    return newMatrix(product(product(product(d.m, rotation(0, 0, 1, z)), rotation(0, 1, 0, y)), rotation(1, 0, 0, x)), d.flat && !x && !y);
  }
  rotateFromVector(x = 0, y = 0) { return this.rotate(x || y ? Math.atan2(y, x) * 180 / Math.PI : 0); }
  rotateAxisAngle(x = 0, y = 0, z = 0, a = 0) { return this.#apply(rotation(Number(x), Number(y), Number(z), Number(a)), !x && !y); }
  skewX(a = 0) { return this.#apply(flat([1, 0, Math.tan(a * Math.PI / 180), 1, 0, 0])); }
  skewY(a = 0) { return this.#apply(flat([1, Math.tan(a * Math.PI / 180), 0, 1, 0, 0])); }
  multiply(o = {}) { return this.#apply(...matrixLike(o)); }
  flipX() { return this.#apply(flat([-1, 0, 0, 1, 0, 0])); }
  flipY() { return this.#apply(flat([1, 0, 0, -1, 0, 0])); }
  inverse() { const d = matrixData.get(this), m = inverse(d.m); return m ? newMatrix(m, d.flat) : newMatrix(new Array(16).fill(NaN), false); }
  transformPoint(p = {}) {
    const { m } = matrixData.get(this), v = [val(p.x), val(p.y), val(p.z), val(p.w, 1)];
    return new DOMPoint(...[0, 1, 2, 3].map((r) => m[r] * v[0] + m[4 + r] * v[1] + m[8 + r] * v[2] + m[12 + r] * v[3]));
  }
  toFloat32Array() { return new global.Float32Array(matrixData.get(this).m); }
  toFloat64Array() { return new global.Float64Array(matrixData.get(this).m); }
  toString() {
    const { m, flat: f } = matrixData.get(this);
    if (!m.every(isFinite)) throw error('InvalidStateError', "Failed to execute 'toString' on 'DOMMatrixReadOnly': DOMMatrix cannot be serialized with NaN or Infinity values.");
    return f ? `matrix(${Object.values(FLAT).map((i) => m[i]).join(', ')})` : `matrix3d(${m.join(', ')})`;
  }
  toJSON() { if (!matrixData.has(this)) throw new TypeError('Illegal invocation'); const o = {}; for (const k of [...Object.keys(FLAT), ...NAMES16, 'is2D', 'isIdentity']) o[k] = this[k]; return o; }
}
const parts = (o) => { const d = matrixData.get(o); return [d.m, d.flat]; };
{
  const members = (writable) => {
    const o = {};
    const add = (n, i) => Object.defineProperty(o, n, {
      get() { const d = matrixData.get(this); if (!d) throw new TypeError('Illegal invocation'); return d.m[i]; },
      set: writable ? function (v) { const d = matrixData.get(this); if (!d) throw new TypeError('Illegal invocation'); d.m[i] = Number(v); if (!(n in FLAT) && ![0, 1, 4, 5, 12, 13].includes(i) && d.m[i] !== IDENTITY[i]) d.flat = false; watched.get(this)?.(this); } : undefined, enumerable: true, configurable: true,
    });
    NAMES16.forEach(add);
    for (const k in FLAT) add(k, FLAT[k]);
    return o;
  };
  extend(DOMMatrixReadOnly.prototype, members(false));
  const self = members(true);
  // Every method that gives a new matrix has a twin that changes this one.
  for (const n of ['translate', 'scale', 'scale3d', 'rotate', 'rotateFromVector', 'rotateAxisAngle', 'skewX', 'skewY', 'multiply']) {
    const f = DOMMatrixReadOnly.prototype[n], name = `${n}Self`;
    self[name] = { [name](...a) { matrixData.set(this, matrixData.get(Reflect.apply(f, this, a))); return this; } }[name];
  }
  self.preMultiplySelf = function preMultiplySelf(o = {}) { const [a, f] = matrixLike(o), d = matrixData.get(this); d.m = product(a, d.m); d.flat &&= f; return this; };
  self.invertSelf = function invertSelf() { matrixData.set(this, matrixData.get(this.inverse())); return this; };
  self.setMatrixValue = function setMatrixValue(s) { if (!matrixData.has(this)) throw new TypeError('Illegal invocation'); need(arguments, 1, 'setMatrixValue', 'DOMMatrix'); const [m, f] = matrixFrom(`${s}`); matrixData.set(this, { m, flat: f }); return this; };
  const make = class DOMMatrix extends DOMMatrixReadOnly {
    static fromMatrix(o = {}) { return matrixOfClass(make, matrixLike(o)); }
    static fromFloat32Array(a) { return matrixOfArray(make, 'Float32Array', a); }
    static fromFloat64Array(a) { return matrixOfArray(make, 'Float64Array', a); }
  };
  extend(make.prototype, self);
  var DOMMatrix = make;
}
expose('DOMMatrixReadOnly', DOMMatrixReadOnly);
expose('DOMMatrix', DOMMatrix, { alias: ['WebKitCSSMatrix', 'SVGMatrix'] });

// ---- canvases ------------------------------------------------------------

let imageBytes;
class ImageData {
  #d; #w; #h;
  static { imageBytes = (i) => [i.#d, i.#w, i.#h]; }
  constructor(a, b, c = undefined) {
    if (arguments.length < 2) throw new TypeError(`Failed to construct 'ImageData': 2 arguments required, but only ${arguments.length} present.`);
    const bad = (m) => { throw error('IndexSizeError', `Failed to construct 'ImageData': ${m}`); };
    if (a !== null && typeof a === 'object') {
      if (!(a instanceof global.Uint8ClampedArray)) throw new TypeError("Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'.");
      this.#d = a; this.#w = b >>> 0;
      if (!this.#w) bad('The source width is zero or not a number.');
      if (!a.length || a.length % 4) throw error('InvalidStateError', "Failed to construct 'ImageData': The input data length is not a multiple of 4.");
      if (a.length / 4 % this.#w) bad('The input data length is not a multiple of (4 * width).');
      this.#h = a.length / 4 / this.#w;
      if (c !== undefined && typeof c !== 'object' && c >>> 0 !== this.#h) bad('The input data length is not equal to (4 * width * height).');
    } else {
      this.#w = a >>> 0; this.#h = b >>> 0;
      if (!this.#w || !this.#h) bad(`The source ${this.#w ? 'height' : 'width'} is zero or not a number.`);
      this.#d = new global.Uint8ClampedArray(this.#w * this.#h * 4);
    }
    Object.defineProperty(this, 'data', { value: this.#d, enumerable: true, configurable: true });
  }
  get width() { return this.#w; } get height() { return this.#h; } get colorSpace() { return 'srgb'; } get pixelFormat() { return 'rgba-unorm8'; }
}
extend(ImageData.prototype, { get data() { return imageBytes(this)[0]; } });
expose('ImageData', ImageData);
const measured = new WeakMap();
class TextMetrics { constructor(key = 0) { secret(key); } }
{
  const o = {};
  ['width', 'actualBoundingBoxLeft', 'actualBoundingBoxRight', 'actualBoundingBoxAscent', 'actualBoundingBoxDescent', 'fontBoundingBoxAscent', 'fontBoundingBoxDescent',
    'emHeightAscent', 'emHeightDescent', 'hangingBaseline', 'alphabeticBaseline', 'ideographicBaseline'].forEach((n, i) => Object.defineProperty(o, n, { get() { return measured.get(this)[i]; }, enumerable: true, configurable: true }));
  extend(TextMetrics.prototype, o);
}
expose('TextMetrics', TextMetrics);

const canvasOf = new WeakMap(), contextOf = new WeakMap(), canvasExtras = new WeakMap();
const extras = (c) => { let e = canvasExtras.get(c); if (!e) canvasExtras.set(c, e = { letterSpacing: '0px', wordSpacing: '0px', fontKerning: 'auto', fontStretch: 'normal', fontVariantCaps: 'normal', textRendering: 'auto', lang: 'inherit', imageSmoothingQuality: 'low' }); return e; };
const contextMembers = {
  get canvas() { return canvasOf.get(this); },
  getContextAttributes() { return { alpha: true, colorSpace: 'srgb', desynchronized: false, willReadFrequently: false }; },
  getTransform() { return new DOMMatrix(N.canvasMatrix(this)); },
  measureText(text) {
    need(arguments, 1, 'measureText', 'CanvasRenderingContext2D');
    const [w, l, r, u, d, up, down, shift] = N.canvasMeasure(this, `${text}`);
    const t = new TextMetrics(SECRET);
    measured.set(t, [w, l, r, u, d, up - shift, down + shift, up - shift, down + shift, up * 0.8 - shift, -shift, -down - shift]);
    return t;
  },
  createImageData(w, h = undefined) {
    if (w instanceof ImageData) return new ImageData(w.width, w.height);
    w = Math.abs(w | 0); h = Math.abs(h | 0);
    if (!w || !h) throw error('IndexSizeError', `Failed to execute 'createImageData' on 'CanvasRenderingContext2D': The source ${w ? 'height' : 'width'} is zero or not a number.`);
    return new ImageData(w, h);
  },
  getImageData(x, y, w, h) {
    need(arguments, 4, 'getImageData', 'CanvasRenderingContext2D');
    x |= 0; y |= 0; w |= 0; h |= 0;
    if (!w || !h) throw error('IndexSizeError', `Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The source ${w ? 'height' : 'width'} is 0.`);
    if (w < 0) { x += w; w = -w; }
    if (h < 0) { y += h; h = -h; }
    return new ImageData(new global.Uint8ClampedArray(N.canvasRead(this, x, y, w, h)), w);
  },
  putImageData(data, x, y, dx = 0, dy = 0, dw = undefined, dh = undefined) {
    need(arguments, 3, 'putImageData', 'CanvasRenderingContext2D');
    if (!(data instanceof ImageData)) throw new TypeError("Failed to execute 'putImageData' on 'CanvasRenderingContext2D': parameter 1 is not of type 'ImageData'.");
    const [b, w, h] = imageBytes(data);
    dw ??= w; dh ??= h; dx |= 0; dy |= 0; dw |= 0; dh |= 0;
    if (dw < 0) { dx += dw; dw = -dw; }
    if (dh < 0) { dy += dh; dh = -dh; }
    N.canvasWrite(this, b, w, h, x | 0, y | 0, dx, dy, dw, dh);
  },
  get filter() { return N.canvasFilter(this); },
  set filter(v) { N.canvasFilter(this, `${v}`); },
  get letterSpacing() { return extras(this).letterSpacing; },
  set letterSpacing(v) { const n = /^(-?[\d.]+)px$/.exec(`${v}`.trim()); if (n) { extras(this).letterSpacing = `${v}`; N.canvasSpacing(this, false, Number(n[1])); } },
  get wordSpacing() { return extras(this).wordSpacing; },
  set wordSpacing(v) { const n = /^(-?[\d.]+)px$/.exec(`${v}`.trim()); if (n) { extras(this).wordSpacing = `${v}`; N.canvasSpacing(this, true, Number(n[1])); } },
};
for (const [n, l] of Object.entries({ fontKerning: ['auto', 'normal', 'none'], fontStretch: null, fontVariantCaps: null, textRendering: null, lang: null, imageSmoothingQuality: ['low', 'medium', 'high'] }))
  Object.defineProperty(contextMembers, n, { get() { return extras(this)[n]; }, set(v) { v = `${v}`; if (!l || l.includes(v)) extras(this)[n] = v; }, enumerable: true, configurable: true });
for (const c of ['CanvasRenderingContext2D', 'OffscreenCanvasRenderingContext2D']) extend(global[c].prototype, contextMembers);
// The context for windows without an element has the same members.
{
  const from = global.CanvasRenderingContext2D.prototype, to = global.OffscreenCanvasRenderingContext2D.prototype;
  for (const k of Reflect.ownKeys(from)) if (!has(to, k)) Object.defineProperty(to, k, Object.getOwnPropertyDescriptor(from, k));
}

class ImageBitmapRenderingContext {
  #c;
  constructor(key = 0, c) { secret(key); this.#c = c; }
  get canvas() { return canvasOf.get(this); }
  transferFromImageBitmap(b) {
    const x = this.#c;
    x.reset();
    if (b !== null) { this.canvas.width = b.width; this.canvas.height = b.height; x.drawImage(b, 0, 0); b.close(); }
  }
}
expose('ImageBitmapRenderingContext', ImageBitmapRenderingContext);
function getContext(canvas, kind, options, make) {
  kind = `${kind}`;
  if (kind === 'experimental-webgl') kind = 'webgl';
  const old = contextOf.get(canvas);
  if (old) return old.kind === kind ? old.context : null;
  if (kind === 'webgl' || kind === 'webgl2') {
    const l = lazily(0)(canvas, kind === 'webgl2', options, make(null));
    if (!l) return null;
    make(l[1]);
    contextOf.set(canvas, { kind, context: l[0], opaque: options?.alpha === false });
    return l[0];
  }
  if (kind === 'webgpu' && global.isSecureContext) {
    const [context, surface] = gpuPart().context(canvas, make(null));
    make(surface);
    contextOf.set(canvas, { kind, context, opaque: false });
    return context;
  }
  if (kind !== '2d' && kind !== 'bitmaprenderer') return null;
  const c = make(options?.alpha === false);
  canvasOf.set(c, canvas);
  const context = kind === '2d' ? c : new ImageBitmapRenderingContext(SECRET, c);
  if (context !== c) canvasOf.set(context, canvas);
  contextOf.set(canvas, { kind, context, opaque: options?.alpha === false });
  return context;
}
const asBlob = (canvas, type, quality) => { const r = N.canvasEncode(canvas, type === undefined ? 'image/png' : `${type}`, quality); return r && new Blob([r[1]], { type: r[0] }); };
extend(global.HTMLCanvasElement.prototype, {
  getContext(kind, options = null) { need(arguments, 1, 'getContext', 'HTMLCanvasElement'); return getContext(this, kind, options, (opaque) => typeof opaque === 'boolean' ? N.context2d(this, opaque) : this); },
  toDataURL(type = 'image/png', quality = undefined) {
    if (!this.width || !this.height) return 'data:,';
    const r = N.canvasEncode(this, `${type}`, quality);
    return `data:${r[0]};base64,${N.base64(r[1])}`;
  },
  toBlob(f, type = 'image/png', quality = undefined) {
    if (!callable(f)) throw new TypeError("Failed to execute 'toBlob' on 'HTMLCanvasElement': parameter 1 is not of type 'Function'.");
    const b = this.width && this.height ? asBlob(this, type, quality) : null;
    setTimeout(() => call(f, undefined, b));
  },
  transferControlToOffscreen() {
    if (contextOf.has(this) || taken.has(this)) throw error('InvalidStateError', `Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': Cannot ${taken.has(this) ? 'transfer control from a canvas for more than one time' : 'transfer control from a canvas that has a rendering context'}.`);
    taken.add(this);
    const { port1, port2 } = new MessageChannel(), o = new OffscreenCanvas(this.width, this.height);
    let c = null;
    port1.onmessage = ({ data: b }) => {
      if (this.width !== b.width) this.width = b.width;
      if (this.height !== b.height) this.height = b.height;
      c ??= N.context2d(this, false);
      c.reset(); c.drawImage(b, 0, 0); b.close();
    };
    showOn(o, port2);
    return o;
  },
});
// What is drawn on an offscreen canvas that belongs to an element is sent to
// it once the script that draws is over.
const taken = new WeakSet(), goneCanvases = new WeakSet(), screens = new WeakMap();
const shown = new Set();
const showOn = (o, port) => { screens.set(o, port); shown.add(o); N.watchCanvases(); };
register('showCanvases', () => {
  for (const o of shown) {
    const port = screens.get(o);
    if (!port) shown.delete(o);
    else if (contextOf.has(o) && N.canvasTake(offscreen(o)) && o.width && o.height) {
      const b = N.newImageBitmap(offscreen(o), 0, 0, 0, 0, 0, 0, false, false);
      N.canvasShown(offscreen(o), false);
      port.postMessage(b, [b]);
    }
  }
});
class OffscreenCanvas extends EventTarget {
  #w; #h; #c = null;
  constructor(w, h) { need(arguments, 2, 'constructor', 'OffscreenCanvas'); super(); this.#w = w >>> 0; this.#h = h >>> 0; }
  #resize() { if (this.#c) N.canvasResize(this.#c, this.#w, this.#h); }
  get width() { return this.#w; } set width(v) { this.#w = v >>> 0; this.#resize(); }
  get height() { return this.#h; } set height(v) { this.#h = v >>> 0; this.#resize(); }
  static surface(o) { return o.#c ??= N.context2d(null, false, o.#w, o.#h); }
  getContext(kind, options = null) { if (goneCanvases.has(this)) throw error('InvalidStateError', "Failed to execute 'getContext' on 'OffscreenCanvas': OffscreenCanvas object is detached"); return getContext(this, kind, options, (opaque) => opaque === null ? null : this.#c = typeof opaque === 'boolean' ? N.context2d(null, opaque, this.#w, this.#h) : opaque); }
  async convertToBlob({ type = 'image/png', quality } = {}) { return asBlob(offscreen(this), type, quality); }
  transferToImageBitmap() { const c = offscreen(this); if (this.width * this.height > 2 ** 27) throw error('InvalidStateError', "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': The canvas is too large."); const b = N.newImageBitmap(c, 0, 0, 0, 0, 0, 0, false, false); if (!N.canvasShown(c, true)) c.reset(); return b; }
}
const offscreen = OffscreenCanvas.surface;
delete OffscreenCanvas.surface;
N.handlers(OffscreenCanvas.prototype, ['contextlost', 'contextrestored']);
expose('OffscreenCanvas', OffscreenCanvas);
/** Set by `codecs.js`: what can be asked about a `VideoFrame`. */
const frames = {};
{
  // Offscreen canvases can be drawn like others.
  for (const c of ['CanvasRenderingContext2D', 'OffscreenCanvasRenderingContext2D']) for (const n of ['drawImage', 'createPattern']) {
    const p = global[c].prototype, f = p[n];
    const o = { [n](image, ...a) { return Reflect.apply(f, this, [image instanceof OffscreenCanvas ? offscreen(image) : frames.is?.(image) ? frames.bitmap(image, this.canvas) : image, ...a]); } };
    Object.defineProperty(o[n], 'length', { value: f.length, configurable: true });
    Object.defineProperty(p, n, { value: o[n], writable: true, enumerable: true, configurable: true });
  }
}
extend(global, {
  async createImageBitmap(image, ...a) {
    need(arguments, 1, 'createImageBitmap', 'Window');
    const o = a.length % 2 ? a.pop() ?? {} : {};
    let [x = 0, y = 0, w = 0, h = 0] = a.map((v) => v | 0);
    if (a.length >= 4 && (!w || !h)) throw new RangeError(`Failed to execute 'createImageBitmap' on 'Window': The crop rect ${w ? 'height' : 'width'} is 0.`);
    for (const k of ['resizeWidth', 'resizeHeight']) if (o[k] !== undefined && !(o[k] >>> 0)) throw error('InvalidStateError', `The ${k} is 0.`);
    if (w < 0) { x += w; w = -w; }
    if (h < 0) { y += h; h = -h; }
    const is = (n) => typeof global[n] === 'function' && image instanceof global[n];
    if (is('CanvasRenderingContext2D') || is('OffscreenCanvasRenderingContext2D')) throw new TypeError("Failed to execute 'createImageBitmap' on 'Window': The provided value is not of type '(Blob or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or ImageData or OffscreenCanvas or SVGImageElement or VideoFrame)'.");
    if ((image instanceof OffscreenCanvas || is('HTMLCanvasElement')) && image.width * image.height > 1 << 28) throw error('InvalidStateError', 'The canvas is too large.');
    const later = (f) => new Promise((r) => setTimeout(() => r(f)));
    if (image instanceof Blob) {
      await later();
      image = N.decodeImage(blobBytes(image), image.type);
      if (!image) throw error('InvalidStateError', 'The source image could not be decoded.');
    } else if (image instanceof ImageData) image = N.bitmapFromPixels(...imageBytes(image), true);
    else if (image instanceof OffscreenCanvas) image = offscreen(image);
    else if (frames.is?.(image)) image = frames.bitmap(image);
    return later(N.newImageBitmap(image, x, y, w, h, o.resizeWidth ?? 0, o.resizeHeight ?? 0, o.imageOrientation === 'flipY', o.premultiplyAlpha === 'none', (o.imageOrientation === 'none' ? 1 : 0) | (o.resizeQuality === 'pixelated' ? 2 : 0)));
  },
});

copies('ImageData', (v) => v instanceof ImageData, (i, put) => { const [d, w, h] = imageBytes(i); put(d); put(w); put(h); }, (get) => { const d = get(), w = get(); get(); return new ImageData(d, w); });
/** The getters of a class as they are before a page changes them. */
const readers = (cls, keys) => keys.map((k) => Object.getOwnPropertyDescriptor(cls.prototype, k).get);
for (const [n, keys] of [['DOMPoint', ['x', 'y', 'z', 'w']], ['DOMRect', ['x', 'y', 'width', 'height']]]) for (const name of [n, `${n}ReadOnly`]) {
  const cls = global[name], read = readers(global[`${n}ReadOnly`], keys);
  copies(name, (v) => v instanceof cls && Object.getPrototypeOf(v) === cls.prototype, (p, put) => { for (const f of read) put(Reflect.apply(f, p, [])); }, (get) => new cls(...keys.map(get)));
}
copies('DOMQuad', (v) => v instanceof DOMQuad, (q, put) => { for (const p of quadData.get(q)) put(p); }, (get) => new DOMQuad(get(), get(), get(), get()));
for (const name of ['DOMMatrixReadOnly', 'DOMMatrix']) {
  const cls = global[name];
  copies(name, (v) => v instanceof cls && Object.getPrototypeOf(v) === cls.prototype, (o, put) => { const { m, flat: f } = matrixData.get(o); put(f); put(new global.Float64Array(m)); },
    (get) => { const flat = get(), m = [...get()]; return new cls(flat ? [m[0], m[1], m[4], m[5], m[12], m[13]] : m); });
}
{
  const { ImageBitmap } = global;
  const write = (b, put) => { const l = N.imagePixels(b); if (!l) throw error('DataCloneError', 'An ImageBitmap with data from another origin could not be cloned.'); l.forEach(put.raw); };
  const read = (raw) => { const w = raw(), h = raw(), exact = raw(); return N.bitmapFromPixels(raw(), w, h, exact); };
  copies('ImageBitmap', (v) => v instanceof ImageBitmap && v.width > 0, write, (get) => read(get.raw));
  moves('ImageBitmap', (v) => v instanceof ImageBitmap, (b) => b.width === 0, (b, put) => { write(b, put); b.close(); }, read);
}
moves('OffscreenCanvas', (v) => v instanceof OffscreenCanvas, (c) => goneCanvases.has(c), (c, put) => {
  if (contextOf.has(c)) throw error('InvalidStateError', 'An OffscreenCanvas could not be transferred because it had a rendering context.');
  put.raw(c.width); put.raw(c.height); put.raw(screens.has(c) ? givePort(screens.get(c)) : 0);
  goneCanvases.add(c); screens.delete(c);
}, (raw) => { const c = new OffscreenCanvas(raw(), raw()), port = raw(); if (port) { N.portTake(port); showOn(c, new MessagePort(SECRET, port)); } return c; });
