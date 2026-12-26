(function (N, global, T) {
'use strict';
// WebGPU (https://gpuweb.github.io/gpuweb/). Descriptions are checked and
// completed here, then go on as JSON; `rustium_gpu` knows objects by number and
// says whether what is done with them is right.
const { Object, Reflect, Map, Set, WeakMap, TypeError, RangeError, Promise, Event, Number, String, Math, Symbol, JSON, Uint8Array, ArrayBuffer, SECRET, extend, error, call, sequence, usv, isView, captureSinks, setTimeout,
  offscreen, isTaken, contextOf, OffscreenCanvas, ImageData, imageBytes, ImageBitmap, isElement, frames, DOMException } = T;
const { read, among, flag, str, flt, dbl, event, shapes, REQUIRED, orNull } = T.makers();
const how = {}, out = {};
const reject = (name, message) => Promise.reject(error(name, message));

// ---- conversions ---------------------------------------------------------

const range = (least, most, type) => (v) => {
  v = +v;
  if (v - v !== 0) throw new TypeError(`Value is ${v === v ? 'infinite and' : 'not a number and'} not of type '${type}'.`);
  v = Math.trunc(v) + 0;
  if (v < least || v > most) throw new TypeError(`Value is outside the '${type}' value range.`);
  return v;
};
const u32 = range(0, 2 ** 32 - 1, 'unsigned long'), i32 = range(-(2 ** 31), 2 ** 31 - 1, 'long'), size = range(0, Number.MAX_SAFE_INTEGER, 'unsigned long long');
const clamped = (v) => { v = Math.min(Math.max(+v || 0, 0), 65535); const f = Math.floor(v), d = v - f; return d > 0.5 || d === 0.5 && f % 2 ? f + 1 : f; };
const label = ['label', usv, ''];
const dict = (name, members) => (v) => read(v, name, members);
const list = (to, what = 'value') => (v) => sequence(v, what).map(to);
const isList = (v) => v !== null && (typeof v === 'object' || typeof v === 'function') && v[Symbol.iterator] !== undefined && v[Symbol.iterator] !== null;
/** A list of numbers, or a dictionary with names for them. */
const several = (name, to, keys, least) => {
  const members = dict(name, [...keys].sort((a, b) => a[0] < b[0] ? -1 : 1).map(([k, other]) => [k, to, other]));
  return (v) => {
    if (!isList(v)) { const d = members(v); return Object.fromEntries(keys.map(([k]) => [k, d[k]])); }
    const l = sequence(v).map(to);
    if (l.length < least || l.length > keys.length) throw new TypeError(`A sequence of ${l.length} numbers is not of type '${name}'.`);
    return Object.fromEntries(keys.map(([k, other], i) => [k, l[i] ?? other]));
  };
};
const extent = several('GPUExtent3D', u32, [['width', REQUIRED], ['height', 1], ['depthOrArrayLayers', 1]], 1);
const origin3 = several('GPUOrigin3D', u32, [['x', 0], ['y', 0], ['z', 0]], 0), origin2 = several('GPUOrigin2D', u32, [['x', 0], ['y', 0]], 0);
const color = several('GPUColor', dbl, [['r', REQUIRED], ['g', REQUIRED], ['b', REQUIRED], ['a', REQUIRED]], 4);
/** What is known about an object of a class. */
const ref = (name) => (v) => { if (!out[name].is(v)) throw new TypeError(`Failed to convert value to '${name}'.`); return out[name].of(v); };
const id = (name) => (v) => ref(name)(v).id;
const viewId = (v) => out.GPUTexture.is(v) ? out.GPUTexture.of(v).id : id('GPUTextureView')(v);

const FORMATS = ('r8unorm r8snorm r8uint r8sint r16unorm r16snorm r16uint r16sint r16float rg8unorm rg8snorm rg8uint rg8sint r32uint r32sint r32float rg16unorm rg16snorm rg16uint rg16sint rg16float '
  + 'rgba8unorm rgba8unorm-srgb rgba8snorm rgba8uint rgba8sint bgra8unorm bgra8unorm-srgb rgb9e5ufloat rgb10a2uint rgb10a2unorm rg11b10ufloat rg32uint rg32sint rg32float rgba16unorm rgba16snorm rgba16uint '
  + 'rgba16sint rgba16float rgba32uint rgba32sint rgba32float stencil8 depth16unorm depth24plus depth24plus-stencil8 depth32float depth32float-stencil8 bc1-rgba-unorm bc1-rgba-unorm-srgb bc2-rgba-unorm '
  + 'bc2-rgba-unorm-srgb bc3-rgba-unorm bc3-rgba-unorm-srgb bc4-r-unorm bc4-r-snorm bc5-rg-unorm bc5-rg-snorm bc6h-rgb-ufloat bc6h-rgb-float bc7-rgba-unorm bc7-rgba-unorm-srgb etc2-rgb8unorm '
  + 'etc2-rgb8unorm-srgb etc2-rgb8a1unorm etc2-rgb8a1unorm-srgb etc2-rgba8unorm etc2-rgba8unorm-srgb eac-r11unorm eac-r11snorm eac-rg11unorm eac-rg11snorm').split(' ');
for (const s of ['4x4', '5x4', '5x5', '6x5', '6x6', '8x5', '8x6', '8x8', '10x5', '10x6', '10x8', '10x10', '12x10', '12x12']) FORMATS.push(`astc-${s}-unorm`, `astc-${s}-unorm-srgb`);
const format = among(FORMATS, 'GPUTextureFormat');
/** The feature that a format needs, if it does. */
const featureOf = (f) => /^bc/.test(f) ? 'texture-compression-bc' : /^e(tc2|ac)/.test(f) ? 'texture-compression-etc2' : /^astc/.test(f) ? 'texture-compression-astc'
  : f === 'depth32float-stencil8' ? f : /^r(g|gba)?16[us]norm$/.test(f) ? 'texture-formats-tier1' : null;
function allowed(d, ...formats) {
  for (const f of formats) {
    const need = f && featureOf(f);
    if (need && !d.has.has(need)) throw new TypeError(`Unsupported GPUTextureFormat, needs the '${need}' feature: ${f}`);
  }
}
const dimension = among(['1d', '2d', '2d-array', 'cube', 'cube-array', '3d'], 'GPUTextureViewDimension');
const compare = among(['never', 'less', 'equal', 'less-equal', 'greater', 'not-equal', 'greater-equal', 'always'], 'GPUCompareFunction');
const aspect = among(['all', 'stencil-only', 'depth-only'], 'GPUTextureAspect');
const space = among(['srgb', 'display-p3'], 'PredefinedColorSpace');
const INDEX = ['uint16', 'uint32'], indexFormat = among(INDEX, 'GPUIndexFormat');

// ---- flags ---------------------------------------------------------------

for (const [name, values] of Object.entries({
  GPUBufferUsage: { MAP_READ: 1, MAP_WRITE: 2, COPY_SRC: 4, COPY_DST: 8, INDEX: 0x10, VERTEX: 0x20, UNIFORM: 0x40, STORAGE: 0x80, INDIRECT: 0x100, QUERY_RESOLVE: 0x200 },
  GPUMapMode: { READ: 1, WRITE: 2 },
  GPUTextureUsage: { COPY_SRC: 1, COPY_DST: 2, TEXTURE_BINDING: 4, STORAGE_BINDING: 8, RENDER_ATTACHMENT: 0x10, TRANSIENT_ATTACHMENT: 0x20 },
  GPUShaderStage: { VERTEX: 1, FRAGMENT: 2, COMPUTE: 4 },
  GPUColorWrite: { RED: 1, GREEN: 2, BLUE: 4, ALPHA: 8, ALL: 15 },
})) {
  const o = {};
  for (const k in values) Object.defineProperty(o, k, { value: values[k], enumerable: true });
  Object.defineProperty(o, Symbol.toStringTag, { value: name, configurable: true });
  Object.defineProperty(global, name, { value: o, writable: true, configurable: true });
}

// ---- sets and limits -----------------------------------------------------

const sets = 'has(1 keys(0 values(0 entries(0 forEach(1 size';
for (const name of ['GPUSupportedFeatures', 'WGSLLanguageFeatures']) how[name] = {
  has: (s, v) => s.set.has(`${v}`), size: (s) => s.set.size,
  keys: (s) => s.set.values(), values: (s) => s.set.values(), entries: (s) => s.set.entries(),
  forEach(s, f, self) {
    if (typeof f !== 'function') throw new TypeError(`Failed to execute 'forEach' on '${name}': parameter 1 is not of type 'Function'.`);
    for (const v of s.set) Reflect.apply(f, self, [v, v, this]);
  },
};
const LIMITS = ('maxTextureDimension1D maxTextureDimension2D maxTextureDimension3D maxTextureArrayLayers maxBindGroups maxBindGroupsPlusVertexBuffers maxImmediateSize maxBindingsPerBindGroup '
  + 'maxDynamicUniformBuffersPerPipelineLayout maxDynamicStorageBuffersPerPipelineLayout maxSampledTexturesPerShaderStage maxSamplersPerShaderStage maxStorageBuffersPerShaderStage maxStorageBuffersInVertexStage '
  + 'maxStorageBuffersInFragmentStage maxStorageTexturesPerShaderStage maxStorageTexturesInVertexStage maxStorageTexturesInFragmentStage maxUniformBuffersPerShaderStage maxUniformBufferBindingSize '
  + 'maxStorageBufferBindingSize minUniformBufferOffsetAlignment minStorageBufferOffsetAlignment maxVertexBuffers maxBufferSize maxVertexAttributes maxVertexBufferArrayStride maxInterStageShaderVariables '
  + 'maxColorAttachments maxColorAttachmentBytesPerSample maxComputeWorkgroupStorageSize maxComputeInvocationsPerWorkgroup maxComputeWorkgroupSizeX maxComputeWorkgroupSizeY maxComputeWorkgroupSizeZ '
  + 'maxComputeWorkgroupsPerDimension').split(' ');
const LARGE = new Set(['maxUniformBufferBindingSize', 'maxStorageBufferBindingSize', 'maxBufferSize']);
const FEATURES = ['core-features-and-limits', 'depth-clip-control', 'depth32float-stencil8', 'texture-compression-bc', 'texture-compression-bc-sliced-3d', 'texture-compression-etc2', 'texture-compression-astc',
  'texture-compression-astc-sliced-3d', 'timestamp-query', 'indirect-first-instance', 'shader-f16', 'rg11b10ufloat-renderable', 'bgra8unorm-storage', 'float32-filterable', 'float32-blendable', 'clip-distances',
  'dual-source-blending', 'subgroups', 'texture-formats-tier1', 'texture-formats-tier2', 'primitive-index', 'texture-component-swizzle', 'subgroup-size-control', 'texture-compression-unaligned', 'atomic-vec2u-min-max'];

// ---- answers that come later ---------------------------------------------

const waiting = new Map(), devices = new Map();
let asked = 0, begun = false;
/** A promise for the answer to a question, which `go` asks. */
function ask(go) {
  begin();
  return new Promise((resolve, reject) => { const n = ++asked; waiting.set(n, { resolve, reject }); try { go(n); } catch (e) { waiting.delete(n); reject(e); } });
}
function begin() {
  if (begun) return;
  begun = true;
  captureSinks.set(N.gpuBegin(), () => { const l = N.gpuTake(); if (l) hear(l); });
}
const makeError = (kind, message) => out[kind === 'validation' ? 'GPUValidationError' : kind === 'internal' ? 'GPUInternalError' : 'GPUOutOfMemoryError']({ message });
function hear([kind, who, ...l]) {
  if (kind === 2) {
    const d = devices.get(who)?.deref(), o = d?.self.deref();
    if (o && !d.gone) N.fire(o, new UncapturedErrorEvent('uncapturederror', { cancelable: true, error: makeError(...l) }));
    return;
  }
  if (kind === 3) return devices.get(who)?.deref()?.lose(l[0] ? 'destroyed' : 'unknown', l[1]);
  const w = waiting.get(who);
  waiting.delete(who);
  w?.resolve(l);
}
// Things that scripts cannot reach any more are given back.
const forgotten = new global.FinalizationRegistry((id) => N.gpuDrop(id));
function thing(name, id, d, desc, more = {}) {
  const o = out[name]({ id, dev: d, label: desc.label, ...more });
  forgotten.register(o, id);
  return o;
}
const { stringify, parse } = JSON;
const make = (kind, d, desc, on = d.id) => N.gpuMake(kind, on, stringify(desc));

// ---- cards and devices ---------------------------------------------------

function known(json) {
  const a = parse(json), set = new Set(a.features);
  return {
    has: set, features: out.GPUSupportedFeatures({ set }), limits: out.GPUSupportedLimits(Object.fromEntries(LIMITS.map((k) => [k, Math.min(a.limits[k], LARGE.has(k) ? Number.MAX_SAFE_INTEGER : 2 ** 31 - 1)]))),
    info: out.GPUAdapterInfo({ vendor: a.vendor, architecture: '', device: '', description: '', subgroupMinSize: a.groups[0], subgroupMaxSize: a.groups[1], isFallbackAdapter: a.fallback }),
  };
}
const ADAPTER = [['featureLevel', str, 'core'], ['forceFallbackAdapter', flag, false], ['powerPreference', among(['low-power', 'high-performance'], 'GPUPowerPreference')], ['xrCompatible', flag, false]];
how.GPU = {
  async requestAdapter(s, options) {
    const d = read(options, 'GPURequestAdapterOptions', ADAPTER);
    if (!['core', 'compatibility'].includes(d.featureLevel) || d.xrCompatible) return null;
    const [id, json] = await ask((n) => N.gpuFind(n, d.powerPreference ?? '', d.forceFallbackAdapter));
    if (id === undefined) return null;
    const o = out.GPUAdapter({ id, used: false, ...known(json) });
    forgotten.register(o, id);
    return o;
  },
  getPreferredCanvasFormat: () => 'bgra8unorm',
  wgslLanguageFeatures: (s) => s.words ??= out.WGSLLanguageFeatures({ set: new Set(N.gpuWords()) }),
};
const limitList = (v) => {
  const o = {};
  if (v === null || typeof v !== 'object' && typeof v !== 'function') throw new TypeError("The provided value is not of type 'record<DOMString, (GPUSize64 or undefined)>'.");
  for (const k of Object.keys(v)) { const n = v[k]; Object.defineProperty(o, k, { value: n === undefined ? n : size(n), enumerable: true, configurable: true }); }
  return o;
};
const DEVICE = [label, ['defaultQueue', dict('GPUQueueDescriptor', [label]), { label: '' }], ['requiredFeatures', list(among(FEATURES, 'GPUFeatureName')), []], ['requiredLimits', limitList, {}]];
how.GPUAdapter = {
  async requestDevice(s, descriptor) {
    const d = read(descriptor, 'GPUDeviceDescriptor', DEVICE), features = new Set(d.requiredFeatures), limits = {};
    for (const f of features) if (!s.has.has(f)) throw new TypeError(`Unsupported feature: ${f}`);
    const most = out.GPUSupportedLimits.of(s.limits);
    for (const [k, n] of Object.entries(d.requiredLimits)) {
      if (n === undefined) continue;
      if (!LIMITS.includes(k)) throw error('OperationError', `The limit "${k}" with a non-undefined value is not recognized.`);
      const least = k.startsWith('min');
      if (least ? n < most[k] || n > 2 ** 31 || (n & n - 1) !== 0 && n !== 2 ** 31 : n > most[k]) throw error('OperationError', `Required limit (${n}) is ${least ? 'not a power of two or less' : 'greater'} than the supported limit (${most[k]}) for ${k}.`);
      const usual = usualLimits()[k];
      limits[k] = least ? Math.min(n, usual) : Math.max(n, usual);
    }
    if (s.used) throw error('OperationError', 'The adapter is invalid because it has already been used to request a device.');
    s.used = true;
    const [id, json] = await ask((n) => N.gpuOpen(n, s.id, stringify({ label: d.label, features: [...features], limits })));
    if (!id) throw error('OperationError', json);
    const k = known(json);
    const dev = { id, label: d.label, has: k.has, features: k.features, limits: k.limits, adapterInfo: k.info, gone: false };
    dev.lost = new Promise((r) => { dev.lose = (reason, message) => { if (!dev.gone) { dev.gone = true; } r(out.GPUDeviceLostInfo({ reason, message })); }; });
    const o = out.GPUDevice(dev);
    dev.self = new global.WeakRef(o);
    dev.queue = out.GPUQueue({ dev, label: d.defaultQueue.label, id });
    // Whoever has the device or its promise hears of it.
    devices.set(id, new global.WeakRef(dev));
    forgotten.register(dev, id);
    return o;
  },
};
let usual;
const usualLimits = () => usual ??= parse(N.gpuLimits());

// ---- what devices make ---------------------------------------------------

const BUFFER = [label, ['mappedAtCreation', flag, false], ['size', size, REQUIRED], ['usage', u32, REQUIRED]];
const TEXTURE = [label, ['dimension', among(['1d', '2d', '3d'], 'GPUTextureDimension'), '2d'], ['format', format, REQUIRED], ['mipLevelCount', u32, 1], ['sampleCount', u32, 1], ['size', extent, REQUIRED],
  ['textureBindingViewDimension', dimension], ['usage', u32, REQUIRED], ['viewFormats', list(format), []]];
const address = among(['clamp-to-edge', 'repeat', 'mirror-repeat'], 'GPUAddressMode'), filter = among(['nearest', 'linear'], 'GPUFilterMode');
const SAMPLER = [label, ['addressModeU', address, 'clamp-to-edge'], ['addressModeV', address, 'clamp-to-edge'], ['addressModeW', address, 'clamp-to-edge'], ['compare', compare], ['lodMaxClamp', flt, 32], ['lodMinClamp', flt, 0],
  ['magFilter', filter, 'nearest'], ['maxAnisotropy', clamped, 1], ['minFilter', filter, 'nearest'], ['mipmapFilter', filter, 'nearest']];
const LAYOUT = [label, ['entries', list(dict('GPUBindGroupLayoutEntry', [
  ['binding', u32, REQUIRED],
  ['buffer', dict('GPUBufferBindingLayout', [['hasDynamicOffset', flag, false], ['minBindingSize', size, 0], ['type', among(['uniform', 'storage', 'read-only-storage'], 'GPUBufferBindingType'), 'uniform']])],
  ['externalTexture', dict('GPUExternalTextureBindingLayout', [])],
  ['sampler', dict('GPUSamplerBindingLayout', [['type', among(['filtering', 'non-filtering', 'comparison'], 'GPUSamplerBindingType'), 'filtering']])],
  ['storageTexture', dict('GPUStorageTextureBindingLayout', [['access', among(['write-only', 'read-only', 'read-write'], 'GPUStorageTextureAccess'), 'write-only'], ['format', format, REQUIRED], ['viewDimension', dimension, '2d']])],
  ['texture', dict('GPUTextureBindingLayout', [['multisampled', flag, false], ['sampleType', among(['float', 'unfilterable-float', 'depth', 'sint', 'uint'], 'GPUTextureSampleType'), 'float'], ['viewDimension', dimension, '2d']])],
  ['visibility', u32, REQUIRED]])), REQUIRED]];
const PIPELINE_LAYOUT = [label, ['bindGroupLayouts', list((v) => v === null || v === undefined ? null : id('GPUBindGroupLayout')(v)), REQUIRED], ['immediateSize', u32, 0]];
const PART = [['buffer', id('GPUBuffer'), REQUIRED], ['offset', size, 0], ['size', size]];
const resource = (v) => {
  for (const n of ['GPUSampler', 'GPUTexture', 'GPUTextureView', 'GPUBuffer', 'GPUExternalTexture']) if (out[n].is(v)) return { id: out[n].of(v).id };
  const p = read(v, 'GPUBufferBinding', PART);
  return { id: p.buffer, offset: p.offset, size: p.size };
};
const GROUP = [label, ['entries', list(dict('GPUBindGroupEntry', [['binding', u32, REQUIRED], ['resource', resource, REQUIRED]])), REQUIRED], ['layout', id('GPUBindGroupLayout'), REQUIRED]];
const layoutOf = (v) => out.GPUPipelineLayout.is(v) ? out.GPUPipelineLayout.of(v).id : (among(['auto'], 'GPUAutoLayoutMode')(v), null);
const SHADER = [label, ['code', usv, REQUIRED], ['compilationHints', list(dict('GPUShaderModuleCompilationHint', [['entryPoint', usv, REQUIRED], ['layout', layoutOf]])), []]];
const constants = (v) => {
  const o = {};
  if (v === null || typeof v !== 'object' && typeof v !== 'function') throw new TypeError("The provided value is not of type 'record<USVString, double>'.");
  for (const k of Object.keys(v)) Object.defineProperty(o, usv(k), { value: dbl(v[k]), enumerable: true, configurable: true });
  return o;
};
const STAGE = [['constants', constants, {}], ['entryPoint', usv], ['module', id('GPUShaderModule'), REQUIRED]];
const COMPUTE = [label, ['layout', layoutOf, REQUIRED], ['compute', dict('GPUProgrammableStage', STAGE), REQUIRED]];
const VERTEX_FORMATS = ['uint8', 'sint8', 'unorm8', 'snorm8', 'uint16', 'sint16', 'unorm16', 'snorm16', 'float16'].flatMap((f) => [f, `${f}x2`, `${f}x4`])
  .concat(['float32', 'uint32', 'sint32'].flatMap((f) => [f, `${f}x2`, `${f}x3`, `${f}x4`]), 'unorm10-10-10-2', 'unorm8x4-bgra', 'snorm10-10-10-2');
const VERTEX = [...STAGE, ['buffers', list(orAbsent(dict('GPUVertexBufferLayout', [['arrayStride', size, REQUIRED],
  ['attributes', list(dict('GPUVertexAttribute', [['format', among(VERTEX_FORMATS, 'GPUVertexFormat'), REQUIRED], ['offset', size, REQUIRED], ['shaderLocation', u32, REQUIRED]])), REQUIRED],
  ['stepMode', among(['vertex', 'instance'], 'GPUVertexStepMode'), 'vertex']]))), []]];
function orAbsent(to) { return (v) => v === null || v === undefined ? null : to(v); }
const factor = among(['zero', 'one', 'src', 'one-minus-src', 'src-alpha', 'one-minus-src-alpha', 'dst', 'one-minus-dst', 'dst-alpha', 'one-minus-dst-alpha', 'src-alpha-saturated', 'constant', 'one-minus-constant', 'src1',
  'one-minus-src1', 'src1-alpha', 'one-minus-src1-alpha'], 'GPUBlendFactor');
const component = dict('GPUBlendComponent', [['dstFactor', factor, 'zero'], ['operation', among(['add', 'subtract', 'reverse-subtract', 'min', 'max'], 'GPUBlendOperation'), 'add'], ['srcFactor', factor, 'one']]);
const FRAGMENT = [...STAGE, ['targets', list(orAbsent(dict('GPUColorTargetState', [['blend', dict('GPUBlendState', [['alpha', component, REQUIRED], ['color', component, REQUIRED]])], ['format', format, REQUIRED], ['writeMask', u32, 15]]))), REQUIRED]];
const stencil = among(['keep', 'zero', 'replace', 'invert', 'increment-clamp', 'decrement-clamp', 'increment-wrap', 'decrement-wrap'], 'GPUStencilOperation');
const KEEP = { compare: 'always', failOp: 'keep', depthFailOp: 'keep', passOp: 'keep' };
const face = dict('GPUStencilFaceState', [['compare', compare, 'always'], ['depthFailOp', stencil, 'keep'], ['failOp', stencil, 'keep'], ['passOp', stencil, 'keep']]);
const DEPTH = [['depthBias', i32, 0], ['depthBiasClamp', flt, 0], ['depthBiasSlopeScale', flt, 0], ['depthCompare', compare], ['depthWriteEnabled', flag], ['format', format, REQUIRED], ['stencilBack', face, KEEP],
  ['stencilFront', face, KEEP], ['stencilReadMask', u32, 2 ** 32 - 1], ['stencilWriteMask', u32, 2 ** 32 - 1]];
const primitive = dict('GPUPrimitiveState', [['cullMode', among(['none', 'front', 'back'], 'GPUCullMode'), 'none'], ['frontFace', among(['ccw', 'cw'], 'GPUFrontFace'), 'ccw'], ['stripIndexFormat', indexFormat],
  ['topology', among(['point-list', 'line-list', 'line-strip', 'triangle-list', 'triangle-strip'], 'GPUPrimitiveTopology'), 'triangle-list'], ['unclippedDepth', flag, false]]);
const multisample = dict('GPUMultisampleState', [['alphaToCoverageEnabled', flag, false], ['count', u32, 1], ['mask', u32, 2 ** 32 - 1]]);
const RENDER = [label, ['layout', layoutOf, REQUIRED], ['depthStencil', dict('GPUDepthStencilState', DEPTH)], ['fragment', dict('GPUFragmentState', FRAGMENT)], ['multisample', multisample], ['primitive', primitive],
  ['vertex', dict('GPUVertexState', VERTEX), REQUIRED]];
const BUNDLE = [label, ['colorFormats', list(orAbsent(format)), REQUIRED], ['depthStencilFormat', format], ['sampleCount', u32, 1], ['depthReadOnly', flag, false], ['stencilReadOnly', flag, false]];
const QUERIES = [label, ['count', u32, REQUIRED], ['type', among(['occlusion', 'timestamp'], 'GPUQueryType'), REQUIRED]];

const compute = (v) => read(v, 'GPUComputePipelineDescriptor', COMPUTE);
function render(s, v) {
  const d = read(v, 'GPURenderPipelineDescriptor', RENDER);
  d.multisample ??= multisample({}); d.primitive ??= primitive({});
  d.primitive.conservative = false; d.primitive.polygonMode = 'fill';
  if (d.primitive.cullMode === 'none') d.primitive.cullMode = null;
  allowed(s, d.depthStencil?.format, ...(d.fragment?.targets.map((t) => t?.format) ?? []));
  return d;
}
/** What is wrong with covering pixels by alpha, if that is wanted. */
function refusal(s, d) {
  if (!d.multisample.alphaToCoverageEnabled) return null;
  const f = d.fragment?.targets[0]?.format;
  if (d.multisample.count === 1) return 'alphaToCoverageEnabled needs more than one sample.';
  if (!f) return 'alphaToCoverageEnabled needs a fragment stage with a first target.';
  if (!/a(8|16|32)(unorm|float)|a2unorm/.test(f) || f === 'rgba32float' && !s.has.has('float32-blendable')) return `alphaToCoverageEnabled needs a first target with alpha that can be blended, not ${f}.`;
  return null;
}
const later = async (s, kind, name, d) => {
  const wrong = kind === 'render' && !s.gone && refusal(s, d);
  if (wrong) throw out.GPUPipelineError({ message: wrong, reason: 'validation' });
  const [id, page, text] = await ask((n) => N.gpuMake(kind, s.id, stringify(d), n));
  if (!id) throw out.GPUPipelineError({ message: text, reason: page ? 'validation' : 'internal' });
  return thing(name, id, s, d);
};
/** Makes something whose description says all about it. */
const simple = (kind, name, what, members, look = undefined) => (s, v) => { const d = read(v, what, members); look?.(s, d); return thing(name, make(kind, s, d), s, d); };
/** The pictures that videos gave, which are only there for one task. */
let imported = null;
how.GPUDevice = {
  destroy(s) { for (const b of [...s.mapped ?? []]) release(b); N.gpuDestroy(s.id); s.lose('destroyed', 'Device was destroyed.'); },
  createBuffer(s, v) {
    const d = read(v, 'GPUBufferDescriptor', BUFFER), m = d.mappedAtCreation;
    if (m && d.size % 4) throw new RangeError("Failed to execute 'createBuffer' on 'GPUDevice': size must be a multiple of 4 when mappedAtCreation is true.");
    if (m && d.size > 2 ** 33) throw new RangeError("Failed to execute 'createBuffer' on 'GPUDevice': Array buffer allocation failed.");
    const o = thing('GPUBuffer', make('buffer', s, d), s, d, { size: d.size, usage: d.usage, mapState: m ? 'mapped' : 'unmapped', part: m ? [0, d.size] : null, writes: m, fresh: m, ranges: [], wait: null });
    if (m) (s.mapped ??= new Set()).add(out.GPUBuffer.of(o));
    return o;
  },
  createTexture(s, v) { const d = read(v, 'GPUTextureDescriptor', TEXTURE); allowed(s, d.format, ...d.viewFormats); return texture(s, d); },
  createSampler: simple('sampler', 'GPUSampler', 'GPUSamplerDescriptor', SAMPLER),
  importExternalTexture(s, v) {
    const d = read(v, 'GPUExternalTextureDescriptor', [label, ['colorSpace', space, 'srgb'], ['source', (x) => { if (!isElement(x, 'HTMLVideoElement') && !frames.is?.(x)) throw new TypeError("Failed to read the 'source' property from 'GPUExternalTextureDescriptor': The provided value is not of type '(HTMLVideoElement or VideoFrame)'."); return x; }, REQUIRED]]);
    const video = !frames.is?.(d.source);
    const old = imported?.get(d.source);
    if (old && old.space === d.colorSpace && old.dev === s) return old.object;
    if (video && d.source.readyState < 2) throw error('InvalidStateError', "Failed to execute 'importExternalTexture' on 'GPUDevice': The video element doesn't have back resource.");
    const id = N.gpuImage(s.id, null, picture(d.source, 'importExternalTexture'), null, null, 0, 0, d.colorSpace === 'srgb' ? 0 : 4);
    const o = thing('GPUExternalTexture', id, s, d);
    if (!imported) { imported = new Map(); setTimeout(() => { for (const e of imported.values()) if (e.video || frames.closed(e.source)) N.gpuDestroy(e.id); imported = null; }); }
    imported.set(d.source, { space: d.colorSpace, dev: s, object: o, id, video, source: d.source });
    return o;
  },
  createBindGroupLayout: simple('groupLayout', 'GPUBindGroupLayout', 'GPUBindGroupLayoutDescriptor', LAYOUT, (s, d) => allowed(s, ...d.entries.map((e) => e.storageTexture?.format))),
  createPipelineLayout: simple('pipelineLayout', 'GPUPipelineLayout', 'GPUPipelineLayoutDescriptor', PIPELINE_LAYOUT),
  createBindGroup: simple('group', 'GPUBindGroup', 'GPUBindGroupDescriptor', GROUP, (s, d) => { d.entries = d.entries.map((e) => ({ binding: e.binding, ...e.resource })); }),
  createShaderModule(s, v) { const d = read(v, 'GPUShaderModuleDescriptor', SHADER); return thing('GPUShaderModule', make('shader', s, { label: d.label, code: d.code }), s, d, { code: d.code }); },
  createComputePipeline(s, v) { const d = compute(v); return thing('GPUComputePipeline', make('compute', s, d), s, d); },
  createRenderPipeline(s, v) { const d = render(s, v), wrong = refusal(s, d); if (wrong) N.gpuComplain(s.id, wrong); return thing('GPURenderPipeline', make('render', s, d), s, d); },
  createComputePipelineAsync: (s, v) => later(s, 'compute', 'GPUComputePipeline', compute(v)),
  createRenderPipelineAsync: (s, v) => later(s, 'render', 'GPURenderPipeline', render(s, v)),
  createCommandEncoder: simple('encoder', 'GPUCommandEncoder', 'GPUCommandEncoderDescriptor', [label]),
  createRenderBundleEncoder(s, v) { const d = read(v, 'GPURenderBundleEncoderDescriptor', BUNDLE); allowed(s, d.depthStencilFormat, ...d.colorFormats); return thing('GPURenderBundleEncoder', make('bundles', s, d), s, d, { draws: 0 }); },
  createQuerySet(s, v) {
    const d = read(v, 'GPUQuerySetDescriptor', QUERIES);
    if (d.type === 'timestamp' && !s.has.has('timestamp-query')) throw new TypeError("Failed to execute 'createQuerySet' on 'GPUDevice': Timestamp queries need the 'timestamp-query' feature.");
    return thing('GPUQuerySet', make('queries', s, { ...d, count: Math.max(d.count, 1) }), s, d, { type: d.type, count: d.count });
  },
  pushErrorScope(s, v) { N.gpuPush(s.id, among(['validation', 'out-of-memory', 'internal'], 'GPUErrorFilter')(v)); },
  async popErrorScope(s) {
    if (s.gone) return null;
    const r = N.gpuPop(s.id);
    if (r === undefined) throw error('OperationError', "Failed to execute 'popErrorScope' on 'GPUDevice': No error scopes to pop.");
    return r && makeError(...r);
  },
};
const texture = (s, d, more = {}) => thing('GPUTexture', make('texture', s, d), s, d, { width: d.size.width, height: d.size.height, depthOrArrayLayers: d.size.depthOrArrayLayers, mipLevelCount: d.mipLevelCount, sampleCount: d.sampleCount,
  dimension: d.dimension, format: d.format, usage: d.usage, textureBindingViewDimension: undefined, ...more });
const VIEW = [label, ['arrayLayerCount', u32], ['aspect', aspect, 'all'], ['baseArrayLayer', u32, 0], ['baseMipLevel', u32, 0], ['dimension', dimension], ['format', format], ['mipLevelCount', u32], ['swizzle', str, 'rgba'], ['usage', u32, 0]];
how.GPUTexture = {
  createView(s, v) {
    const d = read(v, 'GPUTextureViewDescriptor', VIEW);
    if (!/^[01rgba]{4}$/.test(d.swizzle)) throw new TypeError(`Failed to execute 'createView' on 'GPUTexture': '${d.swizzle}' is not a valid swizzle.`);
    allowed(s.dev, d.format);
    return thing('GPUTextureView', make('view', s.dev, { texture: s.id, ...d }, s.id), s.dev, d);
  },
  destroy(s) { N.gpuDestroy(s.id); },
};
how.GPUQuerySet = { destroy(s) { N.gpuDestroy(s.id); } };
for (const n of ['GPUComputePipeline', 'GPURenderPipeline']) how[n] = { getBindGroupLayout(s, i) { return thing('GPUBindGroupLayout', N.gpuLayout(s.id, i >>> 0), s.dev, { label: '' }); } };
/** Counts in the units of strings what the compiler counted in bytes. */
function units(code, from, to) {
  let n = 0;
  for (let b = 0, i = from; b < to && i < code.length; i++) {
    const c = code.charCodeAt(i);
    b += c < 0x80 ? 1 : c < 0x800 || c >= 0xd800 && c < 0xe000 ? 2 : 3; n++;
  }
  return n;
}
how.GPUShaderModule = {
  async getCompilationInfo(s) {
    const l = N.gpuMessages(s.id), messages = [], plain = !/[^\x00-\x7f]/.test(s.code);
    for (let i = 0; i < l.length; i += 6) {
      let [message, type, lineNum, linePos, offset, length] = l.slice(i, i + 6);
      if (!plain && lineNum) { const at = units(s.code, 0, offset); length = units(s.code, at, length); offset = at; linePos = at - (s.code.lastIndexOf('\n', at - 1) + 1) + 1; }
      messages.push(out.GPUCompilationMessage({ message, type, lineNum, linePos, offset, length }));
    }
    return out.GPUCompilationInfo({ messages: Object.freeze(messages) });
  },
};

// ---- buffers that scripts can see ----------------------------------------

const detach = ArrayBuffer.prototype.transfer;
/** Takes the memory of a buffer away from scripts, after writing it back. */
function release(s) {
  const pending = s.wait;
  s.wait = null;
  if (s.mapState !== 'unmapped') {
    for (const r of s.ranges) {
      if (s.writes) N.gpuPut(s.id, r.from, r.data);
      N.gpuPin(r.data, false);
      Reflect.apply(detach, r.data, [0]);
    }
    s.ranges = []; s.part = null; s.fresh = false; s.mapState = 'unmapped';
    s.dev.mapped?.delete(s);
  }
  pending?.(error('AbortError', 'Buffer was unmapped before mapping was resolved.'));
}
how.GPUBuffer = {
  mapAsync(s, mode, from = 0, length = undefined) {
    mode = u32(mode); from = size(from);
    if (length !== undefined) length = size(length);
    if (s.mapState !== 'unmapped') {
      const m = s.wait ? 'Buffer already has an outstanding map pending.' : 'Buffer is already mapped.';
      N.gpuComplain(s.dev.id, m);
      return reject('OperationError', m);
    }
    const all = length ?? Math.max(0, s.size - from);
    return new Promise((resolve, reject) => {
      s.mapState = 'pending'; s.wait = reject; (s.dev.mapped ??= new Set()).add(s);
      const w = s.wait;
      ask((n) => N.gpuMap(n, s.dev.id, s.id, mode, from, length ?? -1)).then(([e]) => {
        if (s.wait !== w) return;
        s.wait = null;
        if (e !== null) { s.mapState = 'unmapped'; s.dev.mapped.delete(s); reject(error(s.dev.gone ? 'AbortError' : 'OperationError', e)); return; }
        s.mapState = 'mapped'; s.part = [from, from + all]; s.writes = mode === 2; s.ranges = [];
        resolve();
      });
    });
  },
  getMappedRange(s, from = 0, length = undefined) {
    from = size(from);
    length = length === undefined ? Math.max(0, s.size - from) : size(length);
    const fail = (m) => { throw error('OperationError', `Failed to execute 'getMappedRange' on 'GPUBuffer': ${m}`); };
    if (s.mapState !== 'mapped') fail('Buffer is not mapped.');
    if (from % 8) fail(`Offset (${from}) is not a multiple of 8.`);
    if (length % 4) fail(`Size (${length}) is not a multiple of 4.`);
    if (from < s.part[0] || from + length > s.part[1]) fail('The range is not within what was mapped.');
    const end = from + length;
    for (const r of s.ranges) if (from < r.from + r.size && r.from < end || (r.size === 0 || length === 0) && (r.size ? from > r.from && from < r.from + r.size : r.from > from && r.from < end)) fail('The range overlaps with one that was asked for before.');
    const data = N.gpuMapped(s.id, from, length) ?? new ArrayBuffer(length);
    N.gpuPin(data, true);
    s.ranges.push({ from, size: length, data });
    return data;
  },
  unmap(s) { const was = s.mapState; release(s); if (was !== 'unmapped') N.gpuUnmap(s.id); },
  destroy(s) { release(s); N.gpuDestroy(s.id); },
};

// ---- the queue -----------------------------------------------------------

const lengthOf = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
/** The bytes of a part of a view or buffer, counted in elements of it. */
function bytes(data, from, count, what, whole = true) {
  let buffer = data, start = 0, length, unit = 1;
  if (isView(data)) { ({ buffer, byteOffset: start, byteLength: length } = data); unit = data.BYTES_PER_ELEMENT ?? 1; }
  else {
    try { length = Reflect.apply(lengthOf, data, []); } catch {
      if (Reflect.apply(Object.prototype.toString, data, []) !== '[object SharedArrayBuffer]') throw new TypeError(`Failed to execute ${what}: parameter is not of type 'ArrayBuffer' or 'ArrayBufferView'.`);
      length = data.byteLength;
    }
  }
  const n = length / unit;
  if (from > n) throw error('OperationError', `Failed to execute ${what}: Data offset is too large.`);
  count ??= n - from;
  if (count > n - from) throw error('OperationError', `Failed to execute ${what}: Data size is too large.`);
  if (whole && count * unit % 4) throw error('OperationError', `Failed to execute ${what}: Number of bytes must be a multiple of 4.`);
  return new Uint8Array(buffer, start + from * unit, count * unit);
}
const LINES = [['bytesPerRow', u32], ['offset', size, 0], ['rowsPerImage', u32]];
const inBuffer = dict('GPUTexelCopyBufferInfo', [...LINES, ['buffer', id('GPUBuffer'), REQUIRED]]);
const IN_TEXTURE = [['aspect', aspect, 'all'], ['mipLevel', u32, 0], ['origin', origin3, { x: 0, y: 0, z: 0 }], ['texture', id('GPUTexture'), REQUIRED]];
const inTexture = dict('GPUTexelCopyTextureInfo', IN_TEXTURE);
/** What the native side can draw, for something that pages can. */
function picture(v, what) {
  if (v instanceof OffscreenCanvas || isElement(v, 'HTMLCanvasElement')) {
    if (isTaken(v)) throw error('InvalidStateError', `Failed to execute '${what}': The canvas has been handed over.`);
    if (!contextOf.has(v)) throw error('OperationError', `Failed to execute '${what}': The canvas has no context.`);
  }
  if (v instanceof OffscreenCanvas) return offscreen(v);
  if (frames.is?.(v)) { if (frames.closed(v)) throw error('InvalidStateError', `Failed to execute '${what}': The VideoFrame has been closed.`); return frames.bitmap(v); }
  return v;
}
const isPicture = (v) => v instanceof ImageData || v instanceof ImageBitmap || v instanceof OffscreenCanvas || frames.is?.(v) || ['HTMLImageElement', 'HTMLVideoElement', 'HTMLCanvasElement'].some((n) => isElement(v, n));
const COPIED = new Set(['r8unorm', 'r16float', 'r32float', 'rg8unorm', 'rg16float', 'rg32float', 'rgba8unorm', 'rgba8unorm-srgb', 'bgra8unorm', 'bgra8unorm-srgb', 'rgb10a2unorm', 'rgba16float', 'rgba32float', 'rg11b10ufloat', 'r16unorm', 'rg16unorm', 'rgba16unorm']);
const FROM = [['flipY', flag, false], ['origin', origin2, { x: 0, y: 0 }], ['source', (v) => { if (!isPicture(v)) throw new TypeError("Failed to read the 'source' property from 'GPUCopyExternalImageSourceInfo': The provided value is not of type '(ImageBitmap or ImageData or HTMLImageElement or HTMLVideoElement or VideoFrame or HTMLCanvasElement or OffscreenCanvas)'."); return v; }, REQUIRED]];
how.GPUQueue = {
  submit(s, l) { N.gpuSubmit(s.id, list(id('GPUCommandBuffer'))(l)); },
  onSubmittedWorkDone: (s) => ask((n) => N.gpuDone(n, s.id)).then(() => undefined),
  writeBuffer(s, b, at, data, from = 0, count = undefined) {
    b = id('GPUBuffer')(b); at = size(at); from = size(from);
    N.gpuWrite(s.id, b, at, bytes(data, from, count === undefined ? undefined : size(count), "'writeBuffer' on 'GPUQueue'"));
  },
  writeTexture(s, to, data, layout, area) {
    to = inTexture(to); layout = read(layout, 'GPUTexelCopyBufferLayout', LINES); area = extent(area);
    if (!isView(data)) data = bytes(data, 0, undefined, "'writeTexture' on 'GPUQueue'", false);
    N.gpuWrite(s.id, stringify([to, { buffer: 0, ...layout }, area]), null, data);
  },
  copyExternalImageToTexture(s, from, to, area) {
    from = read(from, 'GPUCopyExternalImageSourceInfo', FROM);
    to = read(to, 'GPUCopyExternalImageDestInfo', [...IN_TEXTURE.slice(0, 3), ['texture', ref('GPUTexture'), REQUIRED], ['colorSpace', space, 'srgb'], ['premultipliedAlpha', flag, false]]);
    area = extent(area);
    const json = stringify([{ aspect: to.aspect, mipLevel: to.mipLevel, origin: to.origin, texture: to.texture.id }, area]);
    const t = to.texture;
    if ((t.usage & 18) !== 18) return N.gpuComplain(s.id, 'Pictures can only be copied to textures with the usages COPY_DST and RENDER_ATTACHMENT.');
    if (!COPIED.has(t.format)) return N.gpuComplain(s.id, `Pictures cannot be copied to textures with the format ${t.format}.`);
    if (t.sampleCount > 1) return N.gpuComplain(s.id, 'Pictures cannot be copied to textures with several samples.');
    const bits = (from.flipY ? 1 : 0) | (to.premultipliedAlpha ? 2 : 0) | (to.colorSpace === 'srgb' ? 0 : 4), { x, y } = from.origin;
    let l = [picture(from.source, "copyExternalImageToTexture' on 'GPUQueue"), null, null];
    if (from.source instanceof ImageData) l = imageBytes(from.source);
    N.gpuImage(s.id, json, ...l, x, y, bits);
  },
};

// ---- commands ------------------------------------------------------------

const marks = {
  pushDebugGroup(s, v) { N.gpuMark(s.id, usv(v), true); }, popDebugGroup(s) { N.gpuMark(s.id, null, false); }, insertDebugMarker(s, v) { N.gpuMark(s.id, usv(v), false); },
};
const TIMES = [['beginningOfPassWriteIndex', u32], ['endOfPassWriteIndex', u32], ['querySet', id('GPUQuerySet'), REQUIRED]];
const load = among(['load', 'clear'], 'GPULoadOp'), store = among(['store', 'discard'], 'GPUStoreOp');
const PASS = [label, ['colorAttachments', list(orAbsent(dict('GPURenderPassColorAttachment', [['clearValue', color], ['depthSlice', u32], ['loadOp', load, REQUIRED], ['resolveTarget', viewId], ['storeOp', store, REQUIRED], ['view', viewId, REQUIRED]]))), REQUIRED],
  ['depthStencilAttachment', dict('GPURenderPassDepthStencilAttachment', [['depthClearValue', flt], ['depthLoadOp', load], ['depthReadOnly', flag, false], ['depthStoreOp', store], ['stencilClearValue', u32, 0], ['stencilLoadOp', load],
    ['stencilReadOnly', flag, false], ['stencilStoreOp', store], ['view', viewId, REQUIRED]])],
  ['maxDrawCount', size, 50000000], ['occlusionQuerySet', id('GPUQuerySet')], ['timestampWrites', dict('GPURenderPassTimestampWrites', TIMES)]];
const buffer = id('GPUBuffer');
how.GPUCommandEncoder = {
  ...marks,
  beginRenderPass(s, v) { const d = read(v, 'GPURenderPassDescriptor', PASS); return thing('GPURenderPassEncoder', make('renderPass', s.dev, d, s.id), s.dev, d, { draws: 0, most: d.maxDrawCount ?? 50000000, from: s }); },
  beginComputePass(s, v) { const d = read(v, 'GPUComputePassDescriptor', [label, ['timestampWrites', dict('GPUComputePassTimestampWrites', TIMES)]]); return thing('GPUComputePassEncoder', make('computePass', s.dev, d, s.id), s.dev, d); },
  copyBufferToBuffer(s, from, ...l) {
    from = buffer(from);
    let a = 0, to, b = 0, n;
    if (l.length < 3 || out.GPUBuffer.is(l[0])) [to, n] = [buffer(l[0]), l[1]];
    else [a, to, b, n] = [size(l[0]), buffer(l[1]), size(l[2]), l[3]];
    N.gpuEncode('copy', s.id, [from, a, to, b, n === undefined ? -1 : size(n)]);
  },
  copyBufferToTexture(s, from, to, area) { N.gpuEncode('in', s.id, stringify([inBuffer(from), inTexture(to), extent(area)])); },
  copyTextureToBuffer(s, from, to, area) { N.gpuEncode('out', s.id, stringify([inTexture(from), inBuffer(to), extent(area)])); },
  copyTextureToTexture(s, from, to, area) { N.gpuEncode('over', s.id, stringify([inTexture(from), inTexture(to), extent(area)])); },
  clearBuffer(s, b, from = 0, n = undefined) { N.gpuEncode('clear', s.id, [buffer(b), size(from), n === undefined ? -1 : size(n)]); },
  resolveQuerySet(s, set, first, count, to, at) { N.gpuEncode('resolve', s.id, [id('GPUQuerySet')(set), u32(first), u32(count), buffer(to), size(at)]); },
  finish(s, v) { const d = read(v, 'GPUCommandBufferDescriptor', [label]); if (s.over) { s.over = false; N.gpuComplain(s.dev.id, 'More was drawn in a render pass than its maxDrawCount allows.'); } return thing('GPUCommandBuffer', make('finish', s.dev, d, s.id), s.dev, d); },
};
const binding = {
  ...marks,
  setBindGroup(s, i, group, offsets = undefined, start = undefined, count = undefined) {
    i = u32(i);
    group = group === null || group === undefined ? 0 : id('GPUBindGroup')(group);
    if (arguments.length > 4) {
      if (!(offsets instanceof global.Uint32Array)) throw new TypeError("Failed to execute 'setBindGroup': parameter 3 is not of type 'Uint32Array'.");
      start = size(start); count = u32(count);
      if (start + count > offsets.length) throw new RangeError("Failed to execute 'setBindGroup': dynamicOffsetsDataStart + dynamicOffsetsDataLength is larger than the array.");
      offsets = [...offsets.subarray(start, start + count)];
    } else if (offsets !== undefined) offsets = sequence(offsets).map(u32);
    N.gpuGroup(s.id, i, group, offsets ?? null);
  },
  setImmediates(s, at, data, from = 0, count = undefined) {
    at = u32(at); from = size(from);
    N.gpuImmediates(s.id, at, bytes(data, from, count === undefined ? undefined : size(count), "'setImmediates'"));
  },
};
how.GPUComputePassEncoder = {
  ...binding,
  setPipeline(s, p) { N.gpuDraw(s.id, 0, id('GPUComputePipeline')(p)); },
  dispatchWorkgroups(s, x, y = 1, z = 1) { N.gpuDraw(s.id, 3, u32(x), u32(y), u32(z)); },
  dispatchWorkgroupsIndirect(s, b, at) { N.gpuDraw(s.id, 5, buffer(b), size(at)); },
  end(s) { N.gpuEnd(s.id); },
};
const drawing = {
  ...binding,
  setPipeline(s, p) { N.gpuDraw(s.id, 0, id('GPURenderPipeline')(p)); },
  setIndexBuffer(s, b, f, from = 0, n = undefined) { N.gpuDraw(s.id, 2, buffer(b), INDEX.indexOf(indexFormat(f)), size(from), n === undefined ? -1 : size(n)); },
  setVertexBuffer(s, slot, b, from = 0, n = undefined) { N.gpuDraw(s.id, 1, u32(slot), b === null || b === undefined ? 0 : buffer(b), size(from), n === undefined ? -1 : size(n)); },
  draw(s, n, times = 1, first = 0, one = 0) { s.draws++; N.gpuDraw(s.id, 3, u32(n), u32(times), u32(first), u32(one)); },
  drawIndexed(s, n, times = 1, first = 0, base = 0, one = 0) { s.draws++; N.gpuDraw(s.id, 4, u32(n), u32(times), u32(first), i32(base), u32(one)); },
  drawIndirect(s, b, at) { s.draws++; N.gpuDraw(s.id, 5, buffer(b), size(at)); },
  drawIndexedIndirect(s, b, at) { s.draws++; N.gpuDraw(s.id, 6, buffer(b), size(at)); },
};
how.GPURenderPassEncoder = {
  ...drawing,
  setViewport(s, ...l) { N.gpuDraw(s.id, 7, ...l.slice(0, 6).map(flt)); },
  setScissorRect(s, ...l) { N.gpuDraw(s.id, 8, ...l.slice(0, 4).map(u32)); },
  setBlendConstant(s, v) { const c = color(v); N.gpuDraw(s.id, 9, c.r, c.g, c.b, c.a); },
  setStencilReference(s, v) { N.gpuDraw(s.id, 10, u32(v)); },
  beginOcclusionQuery(s, i) { N.gpuDraw(s.id, 11, u32(i)); },
  endOcclusionQuery(s) { N.gpuDraw(s.id, 12); },
  executeBundles(s, l) { N.gpuBundles(s.id, list(ref('GPURenderBundle'))(l).map((b) => { s.draws += b.draws; return b.id; })); },
  end(s) { if (s.draws > s.most) s.from.over = true; N.gpuEnd(s.id); },
};
how.GPURenderBundleEncoder = { ...drawing, finish(s, v) { const d = read(v, 'GPURenderBundleDescriptor', [label]); return thing('GPURenderBundle', make('finish', s.dev, d, s.id), s.dev, d, { draws: s.draws }); } };

// ---- canvases ------------------------------------------------------------

const CONFIG = [['alphaMode', among(['opaque', 'premultiplied'], 'GPUCanvasAlphaMode'), 'opaque'], ['colorSpace', space, 'srgb'], ['device', (v) => { ref('GPUDevice')(v); return v; }, REQUIRED], ['format', format, REQUIRED],
  ['toneMapping', dict('GPUCanvasToneMapping', [['mode', among(['standard', 'extended'], 'GPUCanvasToneMappingMode'), 'standard']])], ['usage', u32, 16], ['viewFormats', list(format), []]];
/** The texture that a canvas would have. It can always be copied for showing
 * it, though pages are only told what they asked for. */
const canvasTexture = (s, usage) => ({ label: '', size: { width: s.canvas.width, height: s.canvas.height, depthOrArrayLayers: 1 }, mipLevelCount: 1, sampleCount: 1, dimension: '2d', format: s.config.format, usage, viewFormats: s.config.viewFormats });
how.GPUCanvasContext = {
  configure(s, v) {
    const d = read(v, 'GPUCanvasConfiguration', CONFIG);
    d.toneMapping ??= { mode: 'standard' };
    const dev = out.GPUDevice.of(d.device);
    allowed(dev, d.format, ...d.viewFormats);
    if (!['bgra8unorm', 'rgba8unorm', 'rgba16float'].includes(d.format)) throw new TypeError(`Failed to execute 'configure' on 'GPUCanvasContext': Unsupported canvas context format '${d.format}'.`);
    if (d.usage & 32) throw new TypeError("Failed to execute 'configure' on 'GPUCanvasContext': Canvases cannot have the usage TRANSIENT_ATTACHMENT.");
    s.config = d; s.now = null;
    N.gpuShow(s.screen, 0, 0, d.alphaMode === 'opaque');
    // What is wrong with the description is told now.
    const probe = canvasTexture(s, d.usage), try_ = () => {
      N.gpuPush(dev.id, 'validation');
      const id = make('texture', dev, probe);
      N.gpuDestroy(id); N.gpuDrop(id);
      return N.gpuPop(dev.id)?.[1];
    };
    const wrong = try_();
    s.bad = false;
    if (wrong) {
      probe.size = { width: 1, height: 1, depthOrArrayLayers: 1 };
      s.bad = !!try_();
      N.gpuComplain(dev.id, wrong);
    }
  },
  unconfigure(s) { s.config = s.now = null; N.gpuShow(s.screen, 0, 0, false); },
  getConfiguration(s) { const c = s.config; return c && { ...c, viewFormats: [...c.viewFormats], toneMapping: { ...c.toneMapping } }; },
  getCurrentTexture(s) {
    const c = s.config;
    if (!c) throw error('InvalidStateError', "Failed to execute 'getCurrentTexture' on 'GPUCanvasContext': Context is not configured.");
    if (s.now && N.gpuShows(s.screen)) return s.now;
    const dev = out.GPUDevice.of(c.device);
    s.now = texture(dev, canvasTexture(s, s.bad ? c.usage : c.usage | 1), { usage: c.usage });
    N.gpuShow(s.screen, dev.id, out.GPUTexture.of(s.now).id, c.alphaMode === 'opaque');
    return s.now;
  },
};

// ---- all classes ---------------------------------------------------------

how.GPUPipelineError = {
  new(message = '', options = undefined) { return { message: `${message}`, ...read(options, 'GPUPipelineErrorInit', [['reason', among(['validation', 'internal'], 'GPUPipelineErrorReason'), REQUIRED]]) }; },
  up: (s) => [s.message, 'GPUPipelineError'],
};
for (const n of ['GPUValidationError', 'GPUOutOfMemoryError', 'GPUInternalError']) how[n] = { new: (message) => ({ message: `${message}` }) };
const relabel = (v) => usv(v);
const TABLE = `
GPUSupportedLimits | ${LIMITS.join(' ')}
GPUSupportedFeatures | ${sets}
WGSLLanguageFeatures | ${sets}
GPUAdapterInfo | vendor architecture device description subgroupMinSize subgroupMaxSize isFallbackAdapter
GPU | requestAdapter{0 getPreferredCanvasFormat(0 wgslLanguageFeatures
GPUAdapter | features limits info requestDevice{0
GPUDevice : EventTarget | features limits adapterInfo queue lost~ onuncapturederror! destroy(0 createBuffer(1 createTexture(1 createSampler(0 importExternalTexture(1 createBindGroupLayout(1 createPipelineLayout(1 createBindGroup(1 createShaderModule(1 createComputePipeline(1 createRenderPipeline(1 createComputePipelineAsync{1 createRenderPipelineAsync{1 createCommandEncoder(0 createRenderBundleEncoder(1 createQuerySet(1 pushErrorScope(1 popErrorScope{0 label=
GPUBuffer | size usage mapState mapAsync{1 getMappedRange(0 unmap(0 destroy(0 label=
GPUTexture | createView(0 destroy(0 width height depthOrArrayLayers mipLevelCount sampleCount dimension format usage textureBindingViewDimension label=
GPUTextureView | label=
GPUExternalTexture | label=
GPUSampler | label=
GPUBindGroupLayout | label=
GPUBindGroup | label=
GPUPipelineLayout | label=
GPUShaderModule | getCompilationInfo{0 label=
GPUCompilationMessage | message type lineNum linePos offset length
GPUCompilationInfo | messages
GPUPipelineError : DOMException | new(0 reason
GPUComputePipeline | getBindGroupLayout(1 label=
GPURenderPipeline | getBindGroupLayout(1 label=
GPUCommandBuffer | label=
GPUCommandEncoder | beginRenderPass(1 beginComputePass(0 copyBufferToBuffer(2 copyBufferToTexture(3 copyTextureToBuffer(3 copyTextureToTexture(3 clearBuffer(1 resolveQuerySet(5 finish(0 pushDebugGroup(1 popDebugGroup(0 insertDebugMarker(1 label=
GPUComputePassEncoder | setPipeline(1 dispatchWorkgroups(1 dispatchWorkgroupsIndirect(2 end(0 pushDebugGroup(1 popDebugGroup(0 insertDebugMarker(1 setBindGroup(2 setImmediates(2 label=
GPURenderPassEncoder | setViewport(6 setScissorRect(4 setBlendConstant(1 setStencilReference(1 beginOcclusionQuery(1 endOcclusionQuery(0 executeBundles(1 end(0 pushDebugGroup(1 popDebugGroup(0 insertDebugMarker(1 setBindGroup(2 setImmediates(2 setPipeline(1 setIndexBuffer(2 setVertexBuffer(2 draw(1 drawIndexed(1 drawIndirect(2 drawIndexedIndirect(2 label=
GPURenderBundle | label=
GPURenderBundleEncoder | finish(0 pushDebugGroup(1 popDebugGroup(0 insertDebugMarker(1 setBindGroup(2 setImmediates(2 setPipeline(1 setIndexBuffer(2 setVertexBuffer(2 draw(1 drawIndexed(1 drawIndirect(2 drawIndexedIndirect(2 label=
GPUQueue | submit(1 onSubmittedWorkDone{0 writeBuffer(3 writeTexture(4 copyExternalImageToTexture(3 label=
GPUQuerySet | destroy(0 type count label=
GPUCanvasContext | canvas configure(1 unconfigure(0 getConfiguration(0 getCurrentTexture(0
GPUDeviceLostInfo | reason message
GPUError | message
GPUValidationError : GPUError | new(1
GPUOutOfMemoryError : GPUError | new(1
GPUInternalError : GPUError | new(1`;
for (const line of TABLE.trim().split('\n')) if (line.endsWith('label=')) (how[line.split(' ')[0]] ??= {})['label='] = relabel;
Object.assign(out, shapes(TABLE, how));
for (const n of ['GPUSupportedFeatures', 'WGSLLanguageFeatures']) {
  const p = out[n].cls.prototype;
  Object.defineProperty(p, Symbol.iterator, { value: p.values, writable: true, configurable: true });
  Object.defineProperty(p, 'keys', { value: p.values, writable: true, enumerable: true, configurable: true });
}
const UncapturedErrorEvent = event('GPUUncapturedErrorEvent', [['error', (v) => { if (!out.GPUError.is(v)) throw new TypeError("Failed to read the 'error' property from 'GPUUncapturedErrorEventInit': Failed to convert value to 'GPUError'."); return v; }, REQUIRED]]);
return {
  gpu: out.GPU({}),
  /** The context of a canvas, and the surface that it draws on. */
  context(canvas, element) {
    const [surface, screen] = N.gpuScreen(element, canvas.width, canvas.height);
    return [out.GPUCanvasContext({ canvas, screen, config: null, now: null }), surface];
  },
};
})
