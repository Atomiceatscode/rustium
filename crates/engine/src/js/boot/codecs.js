(function (N, global, T) {
'use strict';
// WebCodecs (https://w3c.github.io/webcodecs/): pictures and sound as they are
// in memory, and codecs between those and pieces of files. The codecs run on
// threads of their own; see `codecs.rs`.
const { Object, Reflect, Map, WeakMap, Set, TypeError, RangeError, Promise, Math, Number, Array, Symbol, String, Uint8Array, Float32Array, setTimeout, queueMicrotask, extend, error, need, dictionary, call,
  isView, viewBytes, copies, moves, captureSinks, sequence, DOMRectReadOnly, ReadableStream, WritableStream, canvasOf, OffscreenCanvas, offscreen, ImageBitmap, isMedia, isElement } = T;
const { shapes, read, among, str, flag, any, dbl, flt, REQUIRED } = T.makers();
const out = {}, how = {}, callable = (f) => typeof f === 'function';

// ---- numbers and enumerations --------------------------------------------

/** A whole number that has to fit, as `[EnforceRange]` says. */
const whole = (least, most, kind) => (v) => {
  v = Number(v);
  if (v - v !== 0) throw new TypeError(`Value is ${v !== v ? 'not a number' : 'infinite and'} not of type '${kind}'.`);
  v = Math.trunc(v) + 0;
  if (v < least || v > most) throw new TypeError(`Value is outside the '${kind}' value range.`);
  return v;
};
const BIG = Number.MAX_SAFE_INTEGER;
const ulong = whole(0, 4294967295, 'unsigned long'), ulonglong = whole(0, BIG, 'unsigned long long'), longlong = whole(-BIG, BIG, 'long long');
const loose = (v) => { v = Number(v); return v - v !== 0 ? 0 : Math.trunc(v) + 0; };
const bufferish = (v) => isView(v) || N.kind(v) === 'buffer' || Object.prototype.toString.call(v) === '[object SharedArrayBuffer]';
const buffer = (what) => (v) => { if (!bufferish(v)) throw new TypeError(`Failed to read the '${what}' property: The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.`); return v; };
const isDetached = (v) => (isView(v) ? v.buffer : v).detached === true;
/** The bytes of a buffer or a view, which stay those of the page. */
const bytesOf = (v) => isView(v) ? isDetached(v) ? new Uint8Array(0) : new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : new Uint8Array(v);
const copyOf = (v) => new Uint8Array(bytesOf(v));
const callback = (what) => (v) => { if (!callable(v)) throw new TypeError(`Failed to read the '${what}' property: The provided value is not of type 'Function'.`); return v; };
/** Takes buffers away from the page. */
function checkTransfer(l) {
  const seen = new Set();
  for (const b of l) {
    if (N.kind(b) !== 'buffer') throw new TypeError("Failed to convert value to 'ArrayBuffer'.");
    if (b.detached) throw error('DataCloneError', 'Cannot transfer a detached ArrayBuffer.');
    if (seen.has(b)) throw error('DataCloneError', 'Cannot transfer the same ArrayBuffer more than once.');
    seen.add(b);
  }
  return l;
}
const transferList = (v) => sequence(v, 'transfer');
const take = (l) => { for (const b of l) b.transfer(); };

const PRIMARIES = ['bt709', 'bt470bg', 'smpte170m', 'bt2020', 'smpte432'], TRANSFER = ['bt709', 'smpte170m', 'iec61966-2-1', 'linear', 'pq', 'hlg'];
const MATRIX = ['rgb', 'bt709', 'bt470bg', 'smpte170m', 'bt2020-ncl'];
const maybe = (to) => (v) => v === null || v === undefined ? null : to(v);
const SPACE = [['fullRange', maybe(flag), null], ['matrix', maybe(among(MATRIX, 'VideoMatrixCoefficients')), null], ['primaries', maybe(among(PRIMARIES, 'VideoColorPrimaries')), null],
  ['transfer', maybe(among(TRANSFER, 'VideoTransferCharacteristics')), null]];
const readSpace = (v) => read(v, 'VideoColorSpaceInit', SPACE);
const SRGB = { primaries: 'bt709', transfer: 'iec61966-2-1', matrix: 'rgb', fullRange: true }, HD = { primaries: 'bt709', transfer: 'bt709', matrix: 'bt709', fullRange: false };
const SD = { primaries: 'smpte170m', transfer: 'smpte170m', matrix: 'smpte170m', fullRange: false }, WIDE = { primaries: 'bt2020', transfer: 'bt709', matrix: 'bt2020-ncl', fullRange: false };
const NOTHING = { primaries: null, transfer: null, matrix: null, fullRange: null };
/** The colours that a number of `codecs.rs` stands for, and the other way. */
const spaceOf = (n, full = false) => ({ ...[null, HD, SD, WIDE][n], fullRange: full });
const weightsOf = (s) => {
  const more = (s.primaries === 'bt2020' ? 1 : s.primaries === 'smpte432' ? 2 : 0) + (s.transfer === 'pq' ? 4 : s.transfer === 'hlg' ? 8 : 0);
  return (s.matrix === 'bt470bg' || s.matrix === 'smpte170m' ? 2 : s.matrix === 'bt2020-ncl' ? 3 : 1) + 16 * more;
};
const CODES = [{ 1: 'bt709', 5: 'bt470bg', 6: 'smpte170m', 9: 'bt2020', 12: 'smpte432' }, { 1: 'bt709', 6: 'smpte170m', 8: 'linear', 13: 'iec61966-2-1', 14: 'bt709', 15: 'bt709', 16: 'pq', 18: 'hlg' },
  { 0: 'rgb', 1: 'bt709', 5: 'bt470bg', 6: 'smpte170m', 9: 'bt2020-ncl' }];
/** A picture from what `told` in `codecs.rs` gives, and what its colours are. */
function coded(bytes, [f, w, h, weights, full, p, t, m, ...at], other) {
  const planes = [], own = other ?? spaceOf(weights);
  for (let i = 0; i < at.length; i += 2) planes.push({ offset: at[i], stride: at[i + 1] });
  return [{ pix: { bytes: new Uint8Array(bytes), planes }, format: f, coded: [w, h], rect: [0, 0, w, h], meta: {}, clean: true, kept: {} },
    { primaries: CODES[0][p] ?? own.primaries, transfer: CODES[1][t] ?? own.transfer, matrix: CODES[2][m] ?? own.matrix, fullRange: !!full }];
}

// ---- pictures ------------------------------------------------------------

/** For each format its planes: bytes of a sample, and how much smaller it is
 * than the picture in each direction. */
const FORMATS = {};
for (const [n, x, y] of [['I420', 2, 2], ['I422', 2, 1], ['I444', 1, 1]]) for (const a of ['', 'A']) for (const [b, size] of [['', 1], ['P10', 2], ['P12', 2]]) {
  FORMATS[n + a + b] = [[size, 1, 1], [size, x, y], [size, x, y], ...(a ? [[size, 1, 1]] : [])];
}
FORMATS.NV12 = [[1, 1, 1], [2, 2, 2]];
for (const n of ['RGBA', 'RGBX', 'BGRA', 'BGRX']) FORMATS[n] = [[4, 1, 1]];
const isRGB = (f) => f === 'RGBA' || f === 'RGBX' || f === 'BGRA' || f === 'BGRX';
const opaque = (f) => f === 'RGBA' ? 'RGBX' : f === 'BGRA' ? 'BGRX' : f.replace('A', '');
const format = among(Object.keys(FORMATS), 'VideoPixelFormat');
const PLANE = [['offset', ulong, REQUIRED], ['stride', ulong, REQUIRED]];
const layoutList = (v) => sequence(v, 'layout').map((p) => read(p, 'PlaneLayout', PLANE));
const RECT = [['height', Number, 0], ['width', Number, 0], ['x', Number, 0], ['y', Number, 0]];
const rectangle = (v) => read(v, 'DOMRectInit', RECT);
const ALPHA = among(['keep', 'discard'], 'AlphaOption');
const metadata = (v) => { v = dictionary(v, 'VideoFrameMetadata'); const o = {}; if (v.rtpTimestamp !== undefined) o.rtpTimestamp = v.rtpTimestamp >>> 0; return o; };
const FRAME = [['alpha', ALPHA, 'keep'], ['displayHeight', ulong], ['displayWidth', ulong], ['duration', loose], ['flip', flag, false], ['metadata', metadata], ['rotation', dbl, 0], ['timestamp', loose], ['visibleRect', rectangle]];
const MADE = [['codedHeight', ulong, REQUIRED], ['codedWidth', ulong, REQUIRED], ['colorSpace', readSpace], ['displayHeight', ulong], ['displayWidth', ulong], ['duration', ulonglong], ['flip', flag, false],
  ['format', format, REQUIRED], ['layout', layoutList], ['metadata', metadata], ['rotation', dbl, 0], ['timestamp', longlong, REQUIRED], ['transfer', transferList, []], ['visibleRect', rectangle]];

/** Checks a part of a picture. */
function part(r, [w, h], f, what) {
  for (const k of ['x', 'y', 'width', 'height']) if (r[k] - r[k] !== 0) throw new TypeError(`${what}: ${k} is not finite.`);
  const l = [Math.trunc(r.x), Math.trunc(r.y), Math.trunc(r.width), Math.trunc(r.height)];
  if (l[0] < 0 || l[1] < 0) throw new TypeError(`${what}: x and y must not be negative.`);
  if (l[2] <= 0 || l[3] <= 0) throw new TypeError(`${what}: width and height must be greater than zero.`);
  if (l[0] + l[2] > w || l[1] + l[3] > h) throw new TypeError(`${what}: it exceeds the coded size.`);
  for (const [, x, y] of FORMATS[f]) if (l[0] % x || l[1] % y) throw new TypeError(`${what}: x and y are not aligned with samples.`);
  return l;
}
/** Where the planes of a part go, and how many bytes that takes. */
function plan(f, [x, y, w, h], layout, what) {
  const kinds = FORMATS[f], planes = [];
  if (layout && layout.length !== kinds.length) throw new TypeError(`${what}: layout must have ${kinds.length} planes.`);
  let at = 0, end = 0;
  const parts = [];
  kinds.forEach(([size, sx, sy], i) => {
    const bytes = Math.ceil(w / sx) * size, rows = Math.ceil(h / sy);
    const p = layout ? { offset: layout[i].offset, stride: layout[i].stride } : { offset: at, stride: bytes };
    if (p.stride < bytes) throw new TypeError(`${what}: the stride of plane ${i} is too small.`);
    const stop = p.offset + p.stride * rows;
    if (stop > 4294967295) throw new TypeError(`${what}: plane ${i} is too large.`);
    for (const o of parts) if (p.offset < o[1] && o[0] < stop) throw new TypeError(`${what}: planes must not overlap.`);
    parts.push([p.offset, stop]);
    at = stop; end = Math.max(end, stop);
    planes.push({ ...p, bytes, rows, left: x / sx * size, top: y / sy });
  });
  return { planes, size: end };
}
/** Fills in how large a frame is to be shown. */
function display(s, d, what, old = null) {
  if ((d.displayWidth === undefined) !== (d.displayHeight === undefined)) throw new TypeError(`${what}: displayWidth and displayHeight must be given together.`);
  if (d.displayWidth !== undefined) {
    if (!d.displayWidth || !d.displayHeight) throw new TypeError(`${what}: displayWidth and displayHeight must not be zero.`);
    [s.dw, s.dh] = [d.displayWidth, d.displayHeight];
    return;
  }
  let [, , w, h] = s.rect;
  if (old) {
    // As wide for its pixels as the other one was.
    const [ow, oh] = old.rotation % 180 ? [old.dh, old.dw] : [old.dw, old.dh];
    w = Math.round(w * ow / old.rect[2]); h = Math.round(h * oh / old.rect[3]);
    if (!w || !h) throw new TypeError(`${what}: the display size would be zero.`);
  }
  [s.dw, s.dh] = s.rotation % 180 ? [h, w] : [w, h];
}
const straight = (r) => ((Math.round(r % 360 / 90) * 90) % 360 + 360) % 360 + 0;
const newFrame = (s) => out.VideoFrame({ kept: {}, ...s });
const space = (d) => out.VideoColorSpace({ primaries: d.primaries, transfer: d.transfer, matrix: d.matrix, fullRange: d.fullRange });

how.VideoColorSpace = { toJSON: true, new: (init) => readSpace(init) };

const CREATE = "Failed to construct 'VideoFrame'";
function fromBytes(data, init) {
  const d = read(init, 'VideoFrameBufferInit', MADE), f = d.format, size = [d.codedWidth, d.codedHeight];
  if (!size[0] || !size[1]) throw new TypeError(`${CREATE}: codedWidth and codedHeight must not be zero.`);
  if (size[0] > 32767 * 2 || size[1] > 32767 * 2) throw new TypeError(`${CREATE}: the coded size is too large.`);
  const s = { format: f, coded: size, rect: [0, 0, ...size], rotation: straight(d.rotation), flip: d.flip, timestamp: d.timestamp, duration: d.duration ?? null, meta: d.metadata ?? {}, clean: true, kept: {} };
  if (d.visibleRect) s.rect = part(d.visibleRect, size, f, `${CREATE}: Invalid visibleRect`);
  const p = plan(f, [0, 0, ...size], d.layout, CREATE);
  if (isDetached(data)) throw new TypeError(`${CREATE}: data is detached.`);
  const from = bytesOf(data);
  if (from.length < p.size) throw new TypeError(`${CREATE}: data is not large enough.`);
  display(s, d, CREATE);
  checkTransfer(d.transfer);
  // Only the visible part is there from now on.
  const [x, y, w, h] = s.rect;
  s.pix = { bytes: from.slice(0, p.size), planes: p.planes.map((o, i) => ({ offset: o.offset + y / FORMATS[f][i][2] * o.stride + x / FORMATS[f][i][1] * FORMATS[f][i][0], stride: o.stride })) };
  s.coded = [w, h]; s.rect = [0, 0, w, h];
  take(d.transfer);
  s.space = space(d.colorSpace ?? (isRGB(f) ? SRGB : HD));
  return s;
}
function fromImage(image, init) {
  const d = read(init, 'VideoFrameInit', FRAME);
  if (out.VideoFrame.is(image)) {
    const o = out.VideoFrame.of(image);
    if (!o.pix) throw error('InvalidStateError', `${CREATE}: The VideoFrame is closed.`);
    const s = { ...o, kept: {} };
    if (d.timestamp !== undefined) s.timestamp = d.timestamp;
    if (d.duration !== undefined) s.duration = d.duration;
    if (d.metadata) s.meta = d.metadata;
    if (d.alpha === 'discard') s.format = opaque(s.format);
    s.rotation = (o.rotation + (o.flip ? 360 - straight(d.rotation) : straight(d.rotation))) % 360;
    s.flip = o.flip !== d.flip;
    if (d.visibleRect) s.rect = part(d.visibleRect, o.coded, s.format, `${CREATE}: Invalid visibleRect`);
    display(s, d, CREATE, o);
    return s;
  }
  if (image === null || typeof image !== 'object') throw new TypeError(`${CREATE}: The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'.`);
  if (T.isPage && isElement(image, 'HTMLVideoElement')) {
    const m = isMedia(image) ? image : null;
    if (!m || m.readyState < 2) throw error('InvalidStateError', `${CREATE}: Invalid source state`);
  }
  if (global.CSSImageValue && image instanceof global.CSSImageValue) throw error('SecurityError', `${CREATE}: VideoFrames can't be created from tainted sources.`);
  const canvas = image instanceof OffscreenCanvas || T.isPage && isElement(image, 'HTMLCanvasElement');
  const l = N.framePixels(image instanceof OffscreenCanvas ? offscreen(image) : image);
  if (!l) throw error('InvalidStateError', `${CREATE}: The image is not ready.`);
  const [w, h, clean, solid, bytes] = l;
  if (!w || !h) throw error('InvalidStateError', `${CREATE}: The image has no size.`);
  if (!clean) throw error('SecurityError', `${CREATE}: VideoFrames can't be created from tainted sources.`);
  let time = d.timestamp;
  if (time === undefined) {
    if (T.isPage && isElement(image, 'HTMLVideoElement')) time = Math.round(image.currentTime * 1e6);
    else throw new TypeError(`${CREATE}: VideoFrames can only be constructed from this source with a timestamp.`);
  }
  const alpha = canvas ? T.canvasAlpha(image) : image instanceof ImageBitmap || !solid;
  const f = alpha && d.alpha === 'keep' ? 'BGRA' : 'BGRX';
  const s = { format: f, coded: [w, h], rect: [0, 0, w, h], rotation: straight(d.rotation), flip: d.flip, timestamp: time, duration: d.duration ?? null, meta: d.metadata ?? {}, clean, kept: {}, space: space(SRGB),
    pix: { bytes: new Uint8Array(bytes), planes: [{ offset: 0, stride: w * 4 }] } };
  if (d.visibleRect) s.rect = part(d.visibleRect, s.coded, f, `${CREATE}: Invalid visibleRect`);
  display(s, d, CREATE);
  return s;
}
/** A frame as the natives take it. */
const picture = (s) => [s.pix.bytes, s.format, [...s.coded, ...s.rect, weightsOf(s.space), s.space.fullRange ? 1 : 0, ...s.pix.planes.flatMap((p) => [p.offset, p.stride])]];
/** A frame as something that can be drawn. */
function bitmap(s, what = 'The VideoFrame') {
  if (!s.pix) throw error('InvalidStateError', `${what} is closed.`);
  return s.kept.bitmap ??= N.frameBitmap(...picture({ ...s, space: out.VideoColorSpace.of(s.space) }), s.rotation / 90, s.flip, s.dw, s.dh, true, s.clean);
}
const COPY = [['colorSpace', among(['srgb', 'display-p3'], 'PredefinedColorSpace')], ['format', format], ['layout', layoutList], ['rect', rectangle]];
/** What `allocationSize` and `copyTo` are asked for. */
function wanted(s, options, what) {
  if (!s.pix) throw error('InvalidStateError', `${what}: VideoFrame is closed.`);
  const d = read(options, 'VideoFrameCopyToOptions', COPY), f = d.format ?? s.format;
  if (d.format !== undefined && !isRGB(f) && f !== s.format) throw error('NotSupportedError', `${what}: This pixel format conversion is not supported.`);
  const area = d.rect ? part(d.rect, s.coded, s.format, `${what}: Invalid rect`) : s.rect;
  const turns = isRGB(f) && (f !== s.format || d.colorSpace === 'display-p3');
  return { format: f, area, turns, colours: d.colorSpace ?? 'srgb', ...plan(f, turns ? [0, 0, area[2], area[3]] : area, d.layout, what) };
}
function rows(from, own, to, planes) {
  planes.forEach((p, i) => {
    const o = own[i];
    if (!p.left && !p.top && p.stride === o.stride && p.stride === p.bytes) { to.set(from.subarray(o.offset, o.offset + p.stride * p.rows), p.offset); return; }
    for (let y = 0; y < p.rows; y++) { const at = o.offset + (p.top + y) * o.stride + p.left; to.set(from.subarray(at, at + p.bytes), p.offset + y * p.stride); }
  });
}
const rectOf = (l) => new DOMRectReadOnly(...l);
how.VideoFrame = {
  new(...args) {
    const data = args[0];
    if (bufferish(data)) { if (args.length < 2) throw new TypeError(`${CREATE}: 2 arguments required, but only 1 present.`); return fromBytes(data, args[1]); }
    return fromImage(data, args[1]);
  },
  format: (s) => s.pix ? s.format : null, codedWidth: (s) => s.pix ? s.coded[0] : 0, codedHeight: (s) => s.pix ? s.coded[1] : 0,
  codedRect: (s) => s.pix ? s.kept.coded ??= rectOf([0, 0, ...s.coded]) : null, visibleRect: (s) => s.pix ? s.kept.rect ??= rectOf(s.rect) : null,
  rotation: (s) => s.pix ? s.rotation : 0, flip: (s) => s.pix ? s.flip : false, displayWidth: (s) => s.pix ? s.dw : 0, displayHeight: (s) => s.pix ? s.dh : 0,
  colorSpace: (s) => s.pix ? s.space : s.kept.none ??= space(NOTHING),
  metadata(s) { if (!s.pix) throw error('InvalidStateError', "Failed to execute 'metadata' on 'VideoFrame': VideoFrame is closed."); return { ...s.meta }; },
  allocationSize: (s, options) => wanted(s, options, "Failed to execute 'allocationSize' on 'VideoFrame'").size,
  copyTo(s, destination, options) {
    const what = "Failed to execute 'copyTo' on 'VideoFrame'";
    if (!bufferish(destination)) throw new TypeError(`${what}: parameter 1 is not of type 'ArrayBuffer'.`);
    const w = wanted(s, options, what), to = bytesOf(destination);
    if (to.length < w.size) throw new TypeError(`${what}: destination is not large enough.`);
    if (w.turns) {
      const l = picture({ ...s, rect: w.area, space: out.VideoColorSpace.of(s.space) }), from = new Uint8Array(N.frameColours(...l, w.colours));
      if (w.format[0] === 'B') for (let i = 0; i < from.length; i += 4) { const r = from[i]; from[i] = from[i + 2]; from[i + 2] = r; }
      rows(from, [{ offset: 0, stride: w.area[2] * 4 }], to, w.planes);
    } else rows(s.pix.bytes, s.pix.planes, to, w.planes);
    if (w.format[3] === 'X') for (const p of w.planes) for (let y = 0; y < p.rows; y++) for (let i = p.offset + y * p.stride + 3, end = i + p.bytes; i < end; i += 4) to[i] = 255;
    return new Promise((ok) => setTimeout(() => ok(w.planes.map(({ offset, stride }) => ({ offset, stride })))));
  },
  clone(s) { if (!s.pix) throw error('InvalidStateError', "Failed to execute 'clone' on 'VideoFrame': Cannot clone closed VideoFrame."); return newFrame({ ...s, kept: {} }); },
  close(s) { s.pix = null; s.kept = {}; },
};

// ---- sound ---------------------------------------------------------------

const SAMPLES = { u8: 1, s16: 2, s32: 4, f32: 4, 'u8-planar': 1, 's16-planar': 2, 's32-planar': 4, 'f32-planar': 4 };
const sampleFormat = among(Object.keys(SAMPLES), 'AudioSampleFormat'), isPlanar = (f) => f.endsWith('-planar');
const AUDIO = [['data', buffer('data'), REQUIRED], ['format', sampleFormat, REQUIRED], ['numberOfChannels', ulong, REQUIRED], ['numberOfFrames', ulong, REQUIRED], ['sampleRate', flt, REQUIRED], ['timestamp', longlong, REQUIRED],
  ['transfer', transferList, []]];
const AUDIO_COPY = [['format', sampleFormat], ['frameCount', ulong], ['frameOffset', ulong, 0], ['planeIndex', ulong, REQUIRED]];
const newSound = (s) => out.AudioData(s);
/** What part of the samples is asked for. */
function samples(s, options, what) {
  if (!s.pix) throw error('InvalidStateError', `${what}: AudioData is closed.`);
  const d = read(options, 'AudioDataCopyToOptions', AUDIO_COPY), f = d.format ?? s.format;
  if (d.planeIndex >= (isPlanar(f) ? s.numberOfChannels : 1)) throw new RangeError(`${what}: planeIndex is out of range.`);
  if (d.frameOffset >= s.numberOfFrames) throw new RangeError(`${what}: frameOffset is out of range.`);
  const count = d.frameCount ?? s.numberOfFrames - d.frameOffset;
  if (count > s.numberOfFrames - d.frameOffset) throw new RangeError(`${what}: frameCount is out of range.`);
  return { format: f, plane: d.planeIndex, first: d.frameOffset, count, size: count * SAMPLES[f] * (isPlanar(f) ? 1 : s.numberOfChannels) };
}
how.AudioData = {
  new(init) {
    const what = "Failed to construct 'AudioData'", d = read(init, 'AudioDataInit', AUDIO);
    if (!(d.sampleRate > 0)) throw new TypeError(`${what}: sampleRate must be greater than zero.`);
    if (!d.numberOfFrames) throw new TypeError(`${what}: numberOfFrames must be greater than zero.`);
    if (!d.numberOfChannels) throw new TypeError(`${what}: numberOfChannels must be greater than zero.`);
    const size = d.numberOfFrames * d.numberOfChannels * SAMPLES[d.format], from = bytesOf(d.data);
    if (isDetached(d.data)) throw new TypeError(`${what}: data is detached.`);
    if (from.length < size) throw new TypeError(`${what}: data is too small: needs ${size} bytes, received ${from.length}.`);
    checkTransfer(d.transfer);
    const s = { format: d.format, sampleRate: d.sampleRate, numberOfFrames: d.numberOfFrames, numberOfChannels: d.numberOfChannels, timestamp: d.timestamp, pix: from.slice(0, size) };
    take(d.transfer);
    return s;
  },
  format: (s) => s.pix ? s.format : null, sampleRate: (s) => s.pix ? s.sampleRate : 0, numberOfFrames: (s) => s.pix ? s.numberOfFrames : 0, numberOfChannels: (s) => s.pix ? s.numberOfChannels : 0,
  duration: (s) => s.pix ? Math.trunc(s.numberOfFrames * 1e6 / s.sampleRate) : 0,
  allocationSize: (s, options) => samples(s, options, "Failed to execute 'allocationSize' on 'AudioData'").size,
  copyTo(s, destination, options) {
    const what = "Failed to execute 'copyTo' on 'AudioData'";
    if (!bufferish(destination)) throw new TypeError(`${what}: parameter 1 is not of type 'ArrayBuffer'.`);
    const w = samples(s, options, what), to = bytesOf(destination), n = SAMPLES[w.format];
    if (to.length < w.size) throw new RangeError(`${what}: destination is not large enough.`);
    if (w.format === s.format) {
      const step = isPlanar(w.format) ? n : n * s.numberOfChannels, at = (isPlanar(w.format) ? w.plane * s.numberOfFrames * n : 0) + w.first * step;
      to.set(s.pix.subarray(at, at + w.size));
    } else to.set(new Uint8Array(N.samplesTurned(s.pix, s.format, w.format, s.numberOfChannels, s.numberOfFrames, w.plane, w.first, w.count)));
  },
  clone(s) { if (!s.pix) throw error('InvalidStateError', "Failed to execute 'clone' on 'AudioData': Cannot clone closed AudioData."); return newSound({ ...s }); },
  close(s) { s.pix = null; },
};

// ---- pieces of files -----------------------------------------------------

const KINDS = among(['key', 'delta'], 'EncodedChunkType');
const CHUNK = [['data', buffer('data'), REQUIRED], ['duration', ulonglong, null], ['timestamp', longlong, REQUIRED], ['transfer', transferList, []], ['type', KINDS, REQUIRED]];
for (const name of ['EncodedAudioChunk', 'EncodedVideoChunk']) {
  how[name] = {
    new(init) {
      const d = read(init, `${name}Init`, CHUNK);
      checkTransfer(d.transfer);
      if (isDetached(d.data)) throw new TypeError(`Failed to construct '${name}': data is detached.`);
      const s = { type: d.type, timestamp: d.timestamp, duration: d.duration, bytes: copyOf(d.data) };
      take(d.transfer);
      return s;
    },
    byteLength: (s) => s.bytes.length,
    copyTo(s, destination) {
      const what = `Failed to execute 'copyTo' on '${name}'`;
      if (!bufferish(destination)) throw new TypeError(`${what}: parameter 1 is not of type 'ArrayBuffer'.`);
      const to = bytesOf(destination);
      if (to.length < s.bytes.length) throw new TypeError(`${what}: destination is not large enough.`);
      to.set(s.bytes);
    },
  };
}

// ---- codecs --------------------------------------------------------------

const invalid = (text) => error('InvalidStateError', text), unsupported = () => error('NotSupportedError', 'Unsupported configuration. Check isConfigSupported() prior to calling configure().');
const HARDWARE = among(['no-preference', 'prefer-hardware', 'prefer-software'], 'HardwareAcceleration');
const FIELDS = {
  AudioDecoder: ['AudioDecoderConfig', [['codec', str, REQUIRED], ['description', buffer('description')], ['numberOfChannels', ulong, REQUIRED], ['sampleRate', ulong, REQUIRED]]],
  VideoDecoder: ['VideoDecoderConfig', [['codec', str, REQUIRED], ['codedHeight', ulong], ['codedWidth', ulong], ['colorSpace', readSpace], ['description', buffer('description')], ['displayAspectHeight', ulong], ['displayAspectWidth', ulong],
    ['flip', flag, false], ['hardwareAcceleration', HARDWARE, 'no-preference'], ['optimizeForLatency', flag, false], ['rotation', dbl, 0]]],
  AudioEncoder: ['AudioEncoderConfig', [['aac', (v) => read(v, 'AacEncoderConfig', [['format', among(['aac', 'adts'], 'AacBitstreamFormat'), 'aac']])], ['bitrate', ulonglong], ['bitrateMode', among(['constant', 'variable'], 'BitrateMode'), 'variable'],
    ['codec', str, REQUIRED], ['flac', (v) => read(v, 'FlacEncoderConfig', [['blockSize', ulong, 0], ['compressLevel', ulong, 5]])], ['numberOfChannels', ulong, REQUIRED], ['opus', (v) => read(v, 'OpusEncoderConfig', [
      ['application', among(['voip', 'audio', 'lowdelay'], 'OpusApplication'), 'audio'], ['complexity', ulong], ['format', among(['opus', 'ogg'], 'OpusBitstreamFormat'), 'opus'], ['frameDuration', ulonglong, 20000], ['packetlossperc', ulong, 0],
      ['signal', among(['auto', 'music', 'voice'], 'OpusSignal'), 'auto'], ['usedtx', flag, false], ['useinbandfec', flag, false]])], ['sampleRate', ulong, REQUIRED]]],
  VideoEncoder: ['VideoEncoderConfig', [['alpha', ALPHA, 'discard'], ['av1', (v) => read(v, 'AV1EncoderConfig', [['forceScreenContentTools', flag, false]])], ['avc', (v) => read(v, 'AvcEncoderConfig', [['format', among(['annexb', 'avc'], 'AvcBitstreamFormat'), 'avc']])],
    ['bitrate', ulonglong], ['bitrateMode', among(['constant', 'variable', 'quantizer'], 'VideoEncoderBitrateMode'), 'variable'], ['codec', str, REQUIRED], ['contentHint', str], ['displayHeight', ulong], ['displayWidth', ulong], ['framerate', dbl],
    ['hardwareAcceleration', HARDWARE, 'no-preference'], ['height', ulong, REQUIRED], ['hevc', (v) => read(v, 'HevcEncoderConfig', [['format', among(['annexb', 'hevc'], 'HevcBitstreamFormat'), 'hevc']])],
    ['latencyMode', among(['quality', 'realtime'], 'LatencyMode'), 'quality'], ['scalabilityMode', str], ['width', ulong, REQUIRED]]],
};
/** Checks what has to be right in any configuration. */
function checked(name, config) {
  const [what, fields] = FIELDS[name], d = read(config, what, fields), bad = (text) => { throw new TypeError(text); };
  if (!d.codec.trim()) bad('Invalid codec; codec is required.');
  if (d.description !== undefined) { if (isDetached(d.description)) bad('description is detached.'); d.description = copyOf(d.description).buffer; }
  if (name.startsWith('Audio')) {
    if (!d.sampleRate) bad('Invalid sampleRate; it must be greater than zero.');
    if (!d.numberOfChannels) bad('Invalid numberOfChannels; it must be greater than zero.');
    if (d.bitrate === 0) bad('Invalid bitrate; expected range from 1.');
    if (name === 'AudioEncoder' && d.codec === 'opus' && d.bitrate !== undefined && (d.bitrate < 6000 || d.bitrate > 510000 * d.numberOfChannels)) bad('Invalid Opus bitrate.');
    if (d.opus) {
      if (d.opus.frameDuration < 2500 || d.opus.frameDuration > 120000 || d.opus.frameDuration % 2500) bad('Invalid Opus frameDuration.');
      if (d.opus.complexity > 10) bad('Invalid Opus complexity.');
      if (d.opus.packetlossperc > 100) bad('Invalid Opus packetlossperc.');
      d.opus.complexity ??= 9;
    }
    if (d.flac) { if (d.flac.blockSize && (d.flac.blockSize < 16 || d.flac.blockSize > 65535)) bad('Invalid FLAC blockSize.'); if (d.flac.compressLevel > 8) bad('Invalid FLAC compressLevel.'); }
  } else if (name === 'VideoDecoder') {
    if (d.codedWidth === 0 || d.codedHeight === 0 || (d.codedWidth === undefined) !== (d.codedHeight === undefined)) bad('Invalid coded size.');
    if (d.displayAspectWidth === 0 || d.displayAspectHeight === 0 || (d.displayAspectWidth === undefined) !== (d.displayAspectHeight === undefined)) bad('Invalid display aspect.');
  } else {
    if (!d.width || !d.height) bad('Invalid size; width and height must be greater than zero.');
    if (d.displayWidth === 0 || d.displayHeight === 0 || (d.displayWidth === undefined) !== (d.displayHeight === undefined)) bad('Invalid display size.');
    if (d.bitrate === 0) bad('Invalid bitrate; expected range from 1.');
    if (d.framerate !== undefined && !(d.framerate > 0)) bad('Invalid framerate.');
  }
  return d;
}
const RAW = { 'pcm-u8': 1, 'pcm-s16': 1, 'pcm-s24': 1, 'pcm-s32': 1, 'pcm-f32': 1, ulaw: 1, alaw: 1 };
const LAYERS = { L1T1: 1, L1T2: 2, L1T3: 3 };
/** What the encoder is told; the order is that of `job` in `codecs.rs`. */
function numbers(name, d) {
  if (name === 'AudioEncoder') return [d.sampleRate, d.numberOfChannels, d.bitrate ?? 0, d.bitrateMode === 'constant' ? 1 : 0, d.opus?.frameDuration ?? 20000, d.opus?.complexity ?? 9, { voip: 1, lowdelay: 2 }[d.opus?.application] ?? 0,
    { music: 1, voice: 2 }[d.opus?.signal] ?? 0, d.opus?.usedtx ? 1 : 0, d.opus?.useinbandfec ? 1 : 0, d.opus?.packetlossperc ?? 0];
  const bits = d.bitrate ?? Math.max(500000, d.width * d.height * 4);
  return [d.width, d.height, Math.min(bits, 4e9), d.framerate ?? 30, d.scalabilityMode === undefined ? 1 : LAYERS[d.scalabilityMode], d.avc?.format === 'annexb' ? 1 : 0, d.bitrateMode === 'constant' ? 1 : 0, d.latencyMode === 'realtime' ? 1 : 0];
}
function supports(name, d) {
  if (name === 'AudioDecoder') return d.codec in RAW ? d.numberOfChannels <= 32 && d.sampleRate <= 384000 : N.codecKnown(d.codec) === 2 && d.numberOfChannels <= (d.codec === 'opus' ? 255 : 16) && d.sampleRate >= 3000 && d.sampleRate <= 384000;
  if (name === 'VideoDecoder') return N.codecKnown(d.codec) === 1 && d.hardwareAcceleration !== 'prefer-hardware' && !(d.codedWidth > 16384 || d.codedHeight > 16384);
  if (name === 'VideoEncoder') {
    if (d.alpha === 'keep' || d.bitrateMode === 'quantizer' || d.scalabilityMode !== undefined && !(d.scalabilityMode in LAYERS) || d.framerate > 1000) return false;
    // Nothing here is made by a graphics card.
    if (d.hardwareAcceleration === 'prefer-hardware') return false;
  } else if (d.opus && d.opus.format === 'ogg' || d.aac?.format === 'adts') return false;
  return N.codecMakes(d.codec, numbers(name, d));
}
const CODEC = [['error', callback('error'), REQUIRED], ['output', callback('output'), REQUIRED]];
const STATE = { AudioDecoder: 'decodeQueueSize', VideoDecoder: 'decodeQueueSize', AudioEncoder: 'encodeQueueSize', VideoEncoder: 'encodeQueueSize' };

/** Ends what a codec is doing, with an error for those who wait. */
function stop(s, e) {
  if (s.id) { captureSinks.delete(s.id); N.codecEnd(s.id); s.id = 0; }
  s.count = 0; s.epoch++;
  const l = [...s.flushes.values()];
  s.flushes.clear();
  for (const f of l) f.reject(e);
}
/** A codec closes because of an error, which the page hears of first. */
function fail(s, e) {
  if (s.state === 'closed') return;
  s.state = 'closed';
  if (s.id) { captureSinks.delete(s.id); N.codecEnd(s.id); s.id = 0; }
  s.count = 0; s.epoch++;
  const l = [...s.flushes.values()];
  s.flushes.clear();
  call(s.error, undefined, e);
  for (const f of l) f.reject(e);
}
const later = (s, f) => { const n = s.epoch; setTimeout(() => { if (s.epoch === n) f(); }); };
/** Says later that there is nothing more to do. */
function lessWork(s) {
  if (s.telling) return;
  s.telling = true;
  setTimeout(() => { s.telling = false; N.fire(s.self, 'dequeue'); });
}
/** Hears what the thread of a codec has done. */
function hear(s, name) {
  const id = s.id, l = N.codecTake(id) ?? [];
  const taken = l.filter((m) => m[0] === 0).length;
  if (taken) { s.count = Math.max(0, s.count - taken); N.fire(s.self, 'dequeue'); }
  for (const m of l) {
    if (s.id !== id) return;
    if (m[0] === 4) { const f = s.flushes.get(m[1]); s.flushes.delete(m[1]); f?.resolve(); }
    else if (m[0] === 5) fail(s, error('EncodingError', m[1]));
    else if (m[0]) TELL[name](s, m);
  }
}
const TELL = {
  VideoDecoder(s, [, bytes, time, duration, ...more]) {
    const d = s.config, [f, own] = coded(bytes, more), [w, h] = f.coded, c = d.colorSpace;
    Object.assign(f, { rotation: straight(d.rotation), flip: d.flip, timestamp: time, duration: duration < 0 ? null : duration });
    f.space = space(c ? { primaries: c.primaries ?? own.primaries, transfer: c.transfer ?? own.transfer, matrix: c.matrix ?? own.matrix, fullRange: c.fullRange ?? own.fullRange } : own);
    let [dw, dh] = [w, h];
    if (d.displayAspectWidth) { const a = d.displayAspectWidth / d.displayAspectHeight; if (a > w / h) dw = Math.round(h * a); else dh = Math.round(w / a); }
    [f.dw, f.dh] = f.rotation % 180 ? [dh, dw] : [dw, dh];
    call(s.output, undefined, newFrame(f));
  },
  AudioDecoder(s, [, bytes, rate, channels, time]) {
    const pix = new Uint8Array(bytes);
    if (pix.length) call(s.output, undefined, newSound({ format: 'f32', sampleRate: rate, numberOfFrames: pix.length / 4 / channels, numberOfChannels: channels, timestamp: time, pix }));
  },
  VideoEncoder(s, [, bytes, time, duration, key, layer, description, weights]) {
    const d = s.config, chunk = out.EncodedVideoChunk({ type: key ? 'key' : 'delta', timestamp: time, duration: duration < 0 ? null : duration, bytes: new Uint8Array(bytes) }), more = {};
    if (description) s.known = description;
    const pose = s.poses.get(time)?.shift() ?? s.pose;
    if (!s.poses.get(time)?.length) s.poses.delete(time);
    if (s.fresh || s.told !== pose.id) {
      s.fresh = false; s.told = pose.id;
      const c = pose.space ?? spaceOf(weights);
      more.decoderConfig = { codec: d.codec, codedHeight: d.height, codedWidth: d.width, colorSpace: { fullRange: c.fullRange ?? false, matrix: c.matrix ?? 'bt709', primaries: c.primaries ?? 'bt709', transfer: c.transfer ?? 'bt709' },
        ...(s.known?.byteLength ? { description: s.known.slice(0) } : {}), displayAspectHeight: d.displayHeight ?? d.height, displayAspectWidth: d.displayWidth ?? d.width, flip: pose.flip, rotation: pose.rotation };
    }
    if (d.scalabilityMode !== undefined) more.svc = { temporalLayerId: layer };
    call(s.output, undefined, chunk, more);
  },
  AudioEncoder(s, [, bytes, time, duration, , , description]) {
    const d = s.config, chunk = out.EncodedAudioChunk({ type: 'key', timestamp: time, duration: duration < 0 ? null : duration, bytes: new Uint8Array(bytes) }), more = {};
    if (description) s.known = description;
    if (s.fresh) { s.fresh = false; more.decoderConfig = { codec: d.codec, ...(s.known?.byteLength ? { description: s.known.slice(0) } : {}), numberOfChannels: d.numberOfChannels, sampleRate: d.sampleRate }; }
    call(s.output, undefined, chunk, more);
  },
};
let poseId = 0;
/** The attributes and methods that all four have. */
function codec(name) {
  const makes = name.endsWith('Encoder'), size = STATE[name];
  const start = (s, d) => {
    if (!s.id) { s.id = N.codecNew(); captureSinks.set(s.id, () => hear(s, name)); }
    const raw = !makes && d.codec in RAW;
    return N.codecSet(s.id, makes, d.codec, d.description ? new Uint8Array(d.description) : null, makes ? numbers(name, d) : name === 'VideoDecoder' ? [d.codedWidth ?? 0, d.codedHeight ?? 0, d.optimizeForLatency ? 1 : 0] : [d.sampleRate, d.numberOfChannels]) || raw;
  };
  const ready = (s, method) => { if (s.state !== 'configured') throw invalid(`Failed to execute '${method}' on '${name}': Cannot call '${method}' on ${s.state === 'closed' ? 'a closed' : 'an unconfigured'} codec.`); };
  how[name] = {
    new(init) { const d = read(init, `${name}Init`, CODEC); return { output: d.output, error: d.error, state: 'unconfigured', count: 0, id: 0, epoch: 0, flushes: new Map(), flushCount: 0, needsKey: true, poses: new Map() }; },
    born(o, s) { s.self = o; },
    [size]: (s) => s.count,
    configure(s, config) {
      const what = `Failed to execute 'configure' on '${name}'`;
      let d;
      try { d = checked(name, config); } catch (e) { throw e instanceof TypeError ? new TypeError(`${what}: ${e.message}`) : e; }
      if (s.state === 'closed') throw invalid(`${what}: Cannot call 'configure' on a closed codec.`);
      const good = supports(name, d) && !(name === 'AudioDecoder' && ((d.codec === 'flac' || d.codec === 'vorbis') && !d.description || d.codec === 'opus' && d.numberOfChannels > 2 && !(d.description?.byteLength >= 21 + d.numberOfChannels)));
      s.state = 'configured'; s.needsKey = true;
      if (!good) {
        // What was asked for before comes out first.
        s.doomed = true;
        if (!s.id) { later(s, () => fail(s, unsupported())); return; }
        s.changes = [...s.changes ?? [], () => later(s, () => fail(s, unsupported()))];
        if (!s.flushes.has(0)) s.flushes.set(0, changer(s));
        N.codecFlush(s.id, 0);
        return;
      }
      s.doomed = false;
      if (makes) {
        // What is still inside belongs to the configuration before.
        const go = () => { s.config = d; s.fresh = true; s.known = null; };
        s.next = d; s.expects = null;
        if (!s.id) go(); else s.changes = [...s.changes ?? [], go];
        if (s.id) N.codecFlush(s.id, 0);
      } else if (!s.id) s.config = d; else { s.changes = [...s.changes ?? [], () => { s.config = d; }]; N.codecFlush(s.id, 0); }
      // A flush with the number 0 says that all before has come out.
      if (s.id && !s.flushes.has(0)) s.flushes.set(0, changer(s));
      if (!start(s, d)) later(s, () => fail(s, unsupported()));
    },
    flush(s) {
      ready(s, 'flush');
      s.needsKey = true;
      const p = Promise.withResolvers(), n = ++s.flushCount;
      s.flushes.set(n, p);
      if (s.id && !s.doomed) N.codecFlush(s.id, n);
      return p.promise;
    },
    reset(s) {
      if (s.state === 'closed') throw invalid(`Failed to execute 'reset' on '${name}': Cannot call 'reset' on a closed codec.`);
      s.state = 'unconfigured'; s.changes = []; s.config = null; s.doomed = false;
      const had = s.count;
      stop(s, error('AbortError', 'Aborted due to reset()'));
      if (had) lessWork(s);
    },
    close(s) {
      if (s.state === 'closed') throw invalid(`Failed to execute 'close' on '${name}': Cannot call 'close' on a closed codec.`);
      const had = s.count;
      s.state = 'closed';
      stop(s, error('AbortError', 'Aborted due to close()'));
      if (had) lessWork(s);
    },
    isConfigSupported(_, config) {
      const d = checked(name, config);
      return { supported: supports(name, d), config: d };
    },
  };
  const Chunk = name === 'VideoDecoder' ? 'EncodedVideoChunk' : 'EncodedAudioChunk';
  if (!makes) how[name].decode = (s, chunk) => {
    const what = `Failed to execute 'decode' on '${name}'`;
    if (!out[Chunk].is(chunk)) throw new TypeError(`${what}: parameter 1 is not of type '${Chunk}'.`);
    ready(s, 'decode');
    const c = out[Chunk].of(chunk);
    if (s.needsKey && c.type !== 'key') throw error('DataError', `${what}: A key frame is required after configure() or flush().`);
    s.needsKey = false;
    s.count++;
    if (s.id && !s.doomed) N.codecPut(s.id, c.bytes, c.timestamp, c.duration ?? -1, c.type === 'key');
  };
  how[name].ready = ready;
}
/** What happens once the codec has changed to another configuration. */
const changer = (s) => ({ resolve() { const l = s.changes ?? []; l.shift()?.(); if (l.length) s.flushes.set(0, changer(s)); }, reject() { s.changes = []; } });
for (const name in STATE) codec(name);
how.VideoEncoder.encode = (s, frame, options) => {
  const what = "Failed to execute 'encode' on 'VideoEncoder'";
  if (!out.VideoFrame.is(frame)) throw new TypeError(`${what}: parameter 1 is not of type 'VideoFrame'.`);
  const o = read(options, 'VideoEncoderEncodeOptions', [['keyFrame', flag, false]]), f = out.VideoFrame.of(frame);
  if (!f.pix) throw new TypeError(`${what}: Cannot encode closed frame.`);
  how.VideoEncoder.ready(s, 'encode');
  const e = s.expects;
  if (e && (e.rotation !== f.rotation || e.flip !== f.flip)) throw error('DataError', `${what}: Frame orientation does not match the one of the first frame.`);
  if (!e) s.expects = { rotation: f.rotation, flip: f.flip, id: ++poseId, space: isRGB(f.format) ? { ...HD, transfer: 'iec61966-2-1' } : out.VideoColorSpace.of(f.space) };
  s.pose = s.expects;
  s.poses.set(f.timestamp, [...s.poses.get(f.timestamp) ?? [], s.expects]);
  s.count++;
  if (!s.id || s.doomed) return;
  const d = s.next, first = !e;
  if (!N.codecPicture(s.id, d.width, d.height, f.timestamp, f.duration ?? -1, o.keyFrame || first, /^av01\.1/.test(d.codec), ...picture({ ...f, space: out.VideoColorSpace.of(f.space) }))) s.doomed = true, later(s, () => fail(s, error('EncodingError', 'The frame could not be read.')));
};
how.AudioEncoder.encode = (s, data) => {
  const what = "Failed to execute 'encode' on 'AudioEncoder'";
  if (!out.AudioData.is(data)) throw new TypeError(`${what}: parameter 1 is not of type 'AudioData'.`);
  const a = out.AudioData.of(data);
  if (!a.pix) throw new TypeError(`${what}: Cannot encode closed AudioData.`);
  how.AudioEncoder.ready(s, 'encode');
  if (s.expects && (s.expects[0] !== a.sampleRate || s.expects[1] !== a.numberOfChannels) || a.sampleRate !== s.next.sampleRate || a.numberOfChannels !== s.next.numberOfChannels) {
    s.count++; s.doomed = true;
    later(s, () => fail(s, error('EncodingError', 'Input audio buffer is incompatible with codec parameters')));
    return;
  }
  s.expects = [a.sampleRate, a.numberOfChannels];
  s.count++;
  if (s.id && !s.doomed) N.codecSound(s.id, a.pix, a.format, a.sampleRate, a.numberOfChannels, a.numberOfFrames, a.timestamp);
};

// ---- images --------------------------------------------------------------

const IMAGES = ['image/apng', 'image/avif', 'image/jxl', 'image/bmp', 'image/gif', 'image/jpeg', 'image/jpg', 'image/pjpeg', 'image/png', 'image/webp', 'image/x-icon', 'image/vnd.microsoft.icon', 'image/x-png', 'image/x-ms-bmp'];
const mime = (v) => { v = `${v}`; if (!/^\s*[\w!#$%&'*+.^`|~-]+\/[\w!#$%&'*+.^`|~-]+/.test(v)) throw new TypeError("Failed to construct 'ImageDecoder': Invalid type."); return v; };
const source = (v) => { if (bufferish(v) || v instanceof ReadableStream) return v; throw new TypeError("Failed to read the 'data' property from 'ImageDecoderInit': The provided value is not of type '(ArrayBuffer or ArrayBufferView or ReadableStream)'."); };
const IMAGE = [['colorSpaceConversion', among(['none', 'default'], 'ColorSpaceConversion'), 'default'], ['data', source, REQUIRED], ['desiredHeight', ulong], ['desiredWidth', ulong], ['preferAnimation', flag], ['transfer', transferList, []], ['type', str, REQUIRED]];
const essence = (t) => t.split(';')[0].trim().toLowerCase();
const quiet = (p) => { p.promise.catch(() => {}); return p; };
/** For each way that EXIF has to turn a picture, a turn and whether it is
 * mirrored after that. */
const TURNS = [, [0, false], [0, true], [180, false], [180, true], [90, true], [90, false], [270, true], [270, false]];
/** Finds out what is in the bytes that there are. */
function look(s) {
  const count = s.bytes.length ? N.imageTracks(s.bytes) : 0;
  if (count && !s.track) {
    // A sequence is taken if there is one, unless the page wants a picture.
    const which = count > 1 && s.animated !== false ? 1 : 0;
    s.all = [];
    for (let i = 0; i < count; i++) {
      const t = out.ImageTrack({ animated: i === 1 || s.kind === 'image/gif' && !s.complete, frameCount: 0, repetitionCount: 0, selected: i === which, owner: s });
      Object.defineProperty(s.list, `${i}`, { value: t, enumerable: true, configurable: true });
      s.all.push({ track: t, frames: [], turned: 1 });
    }
    s.tracks.count = count; s.tracks.index = which;
    s.track = s.all[which].track;
  }
  for (let i = 0; i < count; i++) {
    const parts = N.imageParts(s.bytes, s.kind, i), a = s.all[i], t = out.ImageTrack.of(a.track);
    if (!parts) { if (s.complete) { t.frameCount ||= 1; if (!a.frames.length) t.animated = false; } continue; }
    const [moving, rounds, turned, ...l] = parts;
    let at = 0;
    a.turned = turned;
    a.frames = l.map(([bytes, ms, ...more]) => { const n = moving ? Math.round(ms * 1000) : null, f = { bytes, more, timestamp: at, duration: n }; at += n ?? 0; return f; });
    t.animated = moving || t.animated && !s.complete;
    t.frameCount = a.frames.length; t.repetitionCount = moving ? rounds < 0 || rounds > 4294967000 ? Infinity : rounds : 0;
  }
  if (count) s.ready.resolve();
  serve(s);
}
function serve(s) {
  const own = s.all?.[s.tracks.index];
  for (const j of s.jobs) {
    const f = own?.frames[j.index];
    // A single picture may not be whole yet.
    if (f && (s.complete || f.duration !== null)) {
      s.jobs.delete(j);
      let [state, colours] = coded(f.bytes, f.more, { ...SRGB, matrix: 'smpte170m' });
      Object.assign(state, { rotation: 0, flip: false, timestamp: f.timestamp, duration: f.duration, dw: state.coded[0], dh: state.coded[1], space: space(colours) });
      const [turn, flip] = TURNS[own.turned];
      if (s.want) {
        const [ww, wh] = turn % 180 ? [s.want[1], s.want[0]] : s.want, l = N.imagePixels(N.newImageBitmap(bitmap(state), 0, 0, 0, 0, ww, wh, false, true)), bytes = new Uint8Array(l[3]);
        for (let i = 0; i < bytes.length; i += 4) { const r = bytes[i]; bytes[i] = bytes[i + 2]; bytes[i + 2] = r; }
        Object.assign(state, { format: /A/.test(state.format) ? 'BGRA' : 'BGRX', coded: [ww, wh], rect: [0, 0, ww, wh], dw: ww, dh: wh, kept: {}, space: space(SRGB), pix: { bytes, planes: [{ offset: 0, stride: ww * 4 }] } });
      }
      Object.assign(state, { rotation: turn, flip, kept: {} });
      if (turn % 180) [state.dw, state.dh] = [state.dh, state.dw];
      j.resolve({ image: out.VideoFrame(state), complete: true });
    } else if (s.complete) { s.jobs.delete(j); j.reject(own?.frames.length ? new RangeError(`Failed to execute 'decode' on 'ImageDecoder': Frame index ${j.index} is out of range.`) : error('EncodingError', 'Failed to decode the image.')); }
  }
}
function finish(s) {
  s.complete = true;
  look(s);
  if (!s.track) { const e = error('EncodingError', 'Failed to retrieve track metadata.'); s.ready.reject(e); s.completed.reject(e); s.broken = e; return; }
  s.completed.resolve();
}
function abort(s, e) { for (const j of s.jobs) j.reject(e); s.jobs.clear(); }
function closeImage(s, e = error('AbortError', 'The ImageDecoder was closed.')) {
  if (s.closed) return;
  s.closed = e;
  abort(s, e); s.ready.reject(e); s.completed.reject(e);
  s.reader?.cancel().catch(() => {});
  s.bytes = new Uint8Array(0);
  if (s.track) { s.all.forEach((_, i) => { delete s.list[`${i}`]; }); s.all = null; s.tracks.count = 0; s.tracks.index = -1; s.track = null; }
}
async function drink(s, stream) {
  try {
    const r = s.reader = stream.getReader();
    for (;;) {
      const { done, value } = await r.read();
      if (s.closed) return;
      if (done) break;
      if (!bufferish(value)) throw new TypeError('The stream has something else than bytes.');
      const more = bytesOf(value), l = new Uint8Array(s.bytes.length + more.length);
      l.set(s.bytes); l.set(more, s.bytes.length); s.bytes = l;
      if (l.length < 1 << 20) look(s);
    }
    finish(s);
  } catch (e) { if (!s.closed) { s.broken = error('EncodingError', 'The data could not be read.'); s.ready.reject(s.broken); s.completed.reject(s.broken); abort(s, s.broken); } }
}
how.ImageDecoder = {
  new(init) {
    const what = "Failed to construct 'ImageDecoder'", d = read(init, 'ImageDecoderInit', IMAGE);
    mime(d.type);
    if ((d.desiredWidth === undefined) !== (d.desiredHeight === undefined) || d.desiredWidth === 0 || d.desiredHeight === 0) throw new TypeError(`${what}: desiredWidth and desiredHeight must be given together.`);
    const s = { kind: essence(d.type), type: d.type, bytes: new Uint8Array(0), all: null, animated: d.preferAnimation, jobs: new Set(), complete: false, want: d.desiredWidth ? [d.desiredWidth, d.desiredHeight] : null, ready: quiet(Promise.withResolvers()), completed: quiet(Promise.withResolvers()) };
    s.tracks = { ready: s.ready.promise, count: 0, index: -1, owner: s };
    s.list = out.ImageTrackList(s.tracks);
    if (d.data instanceof ReadableStream) {
      if (d.data.locked) throw new TypeError(`${what}: ImageDecoder can only accept readable streams that are not yet locked to a reader`);
    } else {
      if (isDetached(d.data)) throw new TypeError(`${what}: data is detached.`);
      if (!bytesOf(d.data).length) throw new TypeError(`${what}: data is empty.`);
      checkTransfer(d.transfer);
      s.bytes = copyOf(d.data);
      take(d.transfer);
    }
    if (!IMAGES.includes(s.kind)) { closeImage(s, error('NotSupportedError', `The image type '${d.type}' is not supported.`)); s.unsupported = true; }
    else if (d.data instanceof ReadableStream) drink(s, d.data);
    else setTimeout(() => { if (!s.closed) finish(s); });
    return s;
  },
  type: (s) => s.closed ? '' : s.type, tracks: (s) => s.list, completed: (s) => s.completed.promise,
  decode(s, options) {
    const d = read(options, 'ImageDecodeOptions', [['completeFramesOnly', flag, true], ['frameIndex', ulong, 0]]);
    if (s.unsupported) throw s.closed;
    if (s.closed) throw invalid("Failed to execute 'decode' on 'ImageDecoder': The decoder has been closed.");
    if (s.broken) throw s.broken;
    if (s.track && s.tracks.index < 0) throw invalid("Failed to execute 'decode' on 'ImageDecoder': No selected track.");
    const p = Promise.withResolvers();
    s.jobs.add({ index: d.frameIndex, resolve: p.resolve, reject: p.reject });
    if (s.complete || s.track) setTimeout(() => serve(s));
    return p.promise;
  },
  reset(s) { abort(s, error('AbortError', 'Aborted due to reset()')); },
  close(s) { closeImage(s); },
  isTypeSupported(_, type) { return IMAGES.includes(essence(mime(type))); },
};
how.ImageTrackList = { length: (s) => s.count, selectedIndex: (s) => s.index, selectedTrack: (s) => s.index < 0 ? null : s.owner.track };
how.ImageTrack = { 'selected='(v, s) {
  v = !!v;
  if (s.owner.closed || v === s.selected) return undefined;
  const o = s.owner, i = o.all.findIndex((a) => out.ImageTrack.of(a.track) === s);
  for (const a of o.all) out.ImageTrack.of(a.track).selected = false;
  o.tracks.index = v ? i : -1;
  if (v) o.track = o.all[i].track;
  abort(o, error('AbortError', 'Aborted by a change of the track'));
  return v;
} };

const TABLE = `
VideoColorSpace | new(0 primaries transfer matrix fullRange
VideoFrame | new(1 format timestamp duration codedWidth codedHeight codedRect visibleRect rotation flip displayWidth displayHeight colorSpace metadata( allocationSize( copyTo{1 clone( close(
AudioData | new(1 format sampleRate numberOfFrames numberOfChannels duration timestamp allocationSize(1 copyTo(2 clone( close(
EncodedAudioChunk | new(1 type timestamp duration byteLength copyTo(1
EncodedVideoChunk | new(1 type timestamp duration byteLength copyTo(1
AudioDecoder : EventTarget | new(1 state decodeQueueSize ondequeue! configure(1 decode(1 flush{ reset( close( .isConfigSupported{1
VideoDecoder : EventTarget | new(1 state decodeQueueSize ondequeue! configure(1 decode(1 flush{ reset( close( .isConfigSupported{1
AudioEncoder : EventTarget | new(1 state encodeQueueSize ondequeue! configure(1 encode(1 flush{ reset( close( .isConfigSupported{1
VideoEncoder : EventTarget | new(1 state encodeQueueSize ondequeue! configure(1 encode(1 flush{ reset( close( .isConfigSupported{1
ImageDecoder | new(1 type complete completed~ tracks decode{ reset( close( .isTypeSupported{1
ImageTrackList | ready~ length selectedIndex selectedTrack
ImageTrack | animated frameCount repetitionCount selected=`;
Object.assign(out, shapes(TABLE, how));
extend(out.ImageTrackList.cls.prototype, { [Symbol.iterator]: Array.prototype[Symbol.iterator] });
Object.defineProperty(out.ImageTrackList.cls.prototype, Symbol.iterator, { enumerable: false });
if (!global.isSecureContext) for (const n of ['AudioDecoder', 'VideoDecoder', 'AudioEncoder', 'VideoEncoder', 'ImageDecoder', 'ImageTrackList', 'ImageTrack']) delete global[n];

// ---- to other worlds, and to be drawn ------------------------------------

{
  const is = (n) => (v) => out[n].is(v);
  const putFrame = (v, put) => {
    const s = out.VideoFrame.of(v);
    if (!s.pix) throw error('DataCloneError', 'A VideoFrame could not be cloned because it was closed.');
    const c = out.VideoColorSpace.of(s.space);
    put.raw(T.agents());
    put.raw(s.pix.bytes.slice().buffer);
    for (const x of [s.format, s.pix.planes.map((p) => [p.offset, p.stride]), s.coded, s.rect, s.rotation, s.flip, s.dw, s.dh, s.timestamp, s.duration, s.meta, [c.primaries, c.transfer, c.matrix, c.fullRange]].map((x) => T.JSON.stringify(x))) put.raw(x);
  };
  const getFrame = (raw) => {
    T.nearby(raw(), 'A VideoFrame');
    const bytes = new Uint8Array(raw()), next = () => T.JSON.parse(raw());
    const f = next(), planes = next().map(([offset, stride]) => ({ offset, stride })), coded = next(), rect = next(), rotation = next(), flip = next(), dw = next(), dh = next(), timestamp = next(), duration = next(), meta = next(), c = next();
    return newFrame({ pix: { bytes, planes }, format: f, coded, rect, rotation, flip, dw, dh, timestamp, duration, meta, clean: true, space: space({ primaries: c[0], transfer: c[1], matrix: c[2], fullRange: c[3] }) });
  };
  copies('VideoFrame', is('VideoFrame'), putFrame, (get) => getFrame(get.raw));
  moves('VideoFrame', is('VideoFrame'), (v) => !out.VideoFrame.of(v).pix, (v, put) => { putFrame(v, put); v.close(); }, getFrame);
  const KEYS = ['format', 'sampleRate', 'numberOfFrames', 'numberOfChannels', 'timestamp'];
  const putSound = (v, put) => {
    const s = out.AudioData.of(v);
    if (!s.pix) throw error('DataCloneError', 'An AudioData could not be cloned because it was closed.');
    put.raw(T.agents());
    put.raw(s.pix.slice().buffer);
    for (const k of KEYS) put.raw(s[k]);
  };
  const getSound = (raw) => { T.nearby(raw(), 'An AudioData'); const s = { pix: new Uint8Array(raw()) }; for (const k of KEYS) s[k] = raw(); return newSound(s); };
  copies('AudioData', is('AudioData'), putSound, (get) => getSound(get.raw));
  moves('AudioData', is('AudioData'), (v) => !out.AudioData.of(v).pix, (v, put) => { putSound(v, put); v.close(); }, getSound);
  for (const n of ['EncodedAudioChunk', 'EncodedVideoChunk']) copies(n, is(n), (v, put) => { const s = out[n].of(v); put.raw(T.agents()); put.raw(s.bytes.slice().buffer); put.raw(s.type); put.raw(s.timestamp); put.raw(s.duration); },
    (get) => { const { raw } = get; T.nearby(raw(), `An ${n}`); return out[n]({ bytes: new Uint8Array(raw()), type: raw(), timestamp: raw(), duration: raw() }); });
}
T.frames.is = (v) => out.VideoFrame.is(v);
T.frames.bitmap = (v, canvas = null) => {
  const s = out.VideoFrame.of(v);
  // Canvases can say that pictures are not to be turned.
  if (!canvas || !s.pix || !s.rotation && !s.flip || canvas instanceof OffscreenCanvas || !N.isUnturned(canvas)) return bitmap(s);
  return bitmap({ ...s, rotation: 0, flip: false, kept: {}, ...s.rotation % 180 ? { dw: s.dh, dh: s.dw } : {} });
};
T.frames.closed = (v) => !out.VideoFrame.of(v).pix;
T.frames.size = (v) => { const s = out.VideoFrame.of(v); return [s.dw, s.dh]; };

// ---- tracks as streams ---------------------------------------------------

if (T.isPage) {
  const { trackOf, watchTrack, makeTrack, tellFrame, endTrack, performance, setInterval, clearInterval } = T, Track = T.classes('MediaStreamTrack');
  const picked = (v) => { if (!(v instanceof Track)) throw new TypeError("Failed to read the 'track' property from 'MediaStreamTrackProcessorInit': Failed to convert value to 'MediaStreamTrack'."); return v; };
  Object.assign(how, {
    MediaStreamTrackProcessor: {
      new(init) {
        const what = "Failed to construct 'MediaStreamTrackProcessor'", d = read(init, 'MediaStreamTrackProcessorInit', [['maxBufferSize', (v) => v & 65535], ['track', picked, REQUIRED]]), t = trackOf(d.track);
        if (t.state === 'ended') throw new TypeError(`${what}: Input track cannot be ended`);
        const video = t.source.kind !== 'audio', most = d.maxBufferSize || (video ? 1 : 10), waiting = [];
        let control = null, off = null, tick = 0, done = false, heard = 0, wanted = false;
        const over = () => { if (done) return; done = true; off?.(); clearInterval(tick); };
        const give = () => { if (wanted && waiting.length) { wanted = false; control.enqueue(waiting.shift()); } };
        const add = (v) => { waiting.push(v); while (waiting.length > most) waiting.shift().close(); give(); };
        const shoot = () => {
          const b = N.feedBitmap(t.source.feed);
          if (b) add(newFrame(fromImage(b, { timestamp: Math.round(performance.now() * 1000), alpha: 'discard' })));
        };
        const listen = () => {
          const l = N.tapSamples(t.source.tap, heard);
          if (!l) return;
          heard = l[0];
          const f = new Uint8Array(l[1]);
          if (f.length) add(newSound({ format: 'f32', sampleRate: l[2], numberOfChannels: l[3], numberOfFrames: f.length / 4 / l[3], timestamp: Math.round(performance.now() * 1000), pix: f }));
        };
        const readable = new ReadableStream({
          start(c) {
            control = c;
            off = watchTrack(d.track, (e) => { if (e === 'frame' && video && t.enabled) shoot(); else if (e === 'ended') { give(); over(); try { c.close(); } catch {} } });
            if (!video) tick = setInterval(listen, 20);
            else if (t.source.frames) queueMicrotask(shoot);
          },
          pull() { wanted = true; give(); }, cancel() { over(); for (const v of waiting.splice(0)) v.close(); },
        }, { highWaterMark: 0 });
        return { readable };
      },
    },
    MediaStreamTrackGenerator: {
      new(init) {
        const what = "Failed to construct 'MediaStreamTrackGenerator'", d = read(init, 'MediaStreamTrackGeneratorInit', [['kind', str, REQUIRED]]);
        if (d.kind !== 'audio' && d.kind !== 'video') throw new TypeError(`${what}: Invalid track generator kind`);
        return { kind: d.kind };
      },
    },
  });
  const made = shapes('MediaStreamTrackProcessor | new(1 readable', how);
  Object.assign(out, made);
  const kept = new WeakMap(), what = "Failed to construct 'MediaStreamTrackGenerator'";
  class MediaStreamTrackGenerator extends Track {
    constructor(init) {
      if (!arguments.length) throw new TypeError(`${what}: 1 argument required, but only 0 present.`);
      const { kind } = how.MediaStreamTrackGenerator.new(init), video = kind === 'video', source = { kind, feed: video ? N.feedNew() : 0, tap: video ? undefined : N.audio(['tap'])[0], frames: 0, label: '' };
      const t = makeTrack(source, {}, function (key) { return Reflect.construct(Track, [key], MediaStreamTrackGenerator); });
      kept.set(t, { writable: new WritableStream({
        write(v) {
          if (trackOf(t).state === 'ended') throw invalid('Stream closed');
          if (!(video ? out.VideoFrame : out.AudioData).is(v)) throw new TypeError(video ? 'Input is not a VideoFrame.' : 'Input is not an AudioData.');
          if (video) {
            const b = T.frames.bitmap(v), size = N.feedFrom(source.feed, b);
            if (size) tellFrame(source, size);
          } else { const a = out.AudioData.of(v); if (a.pix) N.tapPour(source.tap, a.pix, a.format, a.sampleRate, a.numberOfChannels, a.numberOfFrames); }
          v.close();
        },
        close() { endTrack(t, true); }, abort() { endTrack(t, true); },
      }) });
      return t;
    }
    get writable() { const s = kept.get(this); if (!s) throw new TypeError('Illegal invocation'); return s.writable; }
  }
  T.expose('MediaStreamTrackGenerator', MediaStreamTrackGenerator);
  if (!global.isSecureContext) for (const n of ['MediaStreamTrackProcessor', 'MediaStreamTrackGenerator']) delete global[n];
}
return out;
})
