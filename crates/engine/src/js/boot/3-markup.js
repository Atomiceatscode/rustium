// ---- sanitizing ----------------------------------------------------------

const HTML_NS = 'http://www.w3.org/1999/xhtml', SVG_NS = 'http://www.w3.org/2000/svg', MATH_NS = 'http://www.w3.org/1998/Math/MathML';
/** Elements with the attributes that only they may have, and attributes for all. */
const SAFE = {
  [HTML_NS]: 'a:href,hreflang,type abbr address article aside b bdi bdo blockquote:cite body br caption cite code col:span colgroup:span data:value dd del:cite,datetime dfn div dl dt em figcaption figure footer h1 h2 h3 h4 h5 h6 head header hgroup hr html i ins:cite,datetime kbd li:value main mark menu nav ol:reversed,start,type p pre q rp rt ruby s samp search section small span strong sub sup table tbody td:colspan,headers,rowspan tfoot th:abbr,colspan,headers,rowspan,scope thead time:datetime title tr u ul var wbr',
  [MATH_NS]: 'a:href,hreflang,type math merror mfrac mi mmultiscripts mn mo:fence,form,largeop,lspace,maxsize,minsize,movablelimits,rspace,separator,stretchy,symmetric mover:accent mpadded:depth,height,lspace,voffset,width mphantom mprescripts mroot mrow ms mspace:depth,height,width msqrt mstyle msub msubsup msup mtable mtd:columnspan,rowspan mtext mtr munder:accentunder munderover:accent,accentunder semantics',
  [SVG_NS]: 'a:href,hreflang,type circle:cx,cy,pathLength,r defs desc ellipse:cx,cy,pathLength,rx,ry foreignObject:height,width,x,y g line:pathLength,x1,x2,y1,y2 marker:markerHeight,markerUnits,markerWidth,orient,preserveAspectRatio,refX,refY,viewBox metadata path:d,pathLength polygon:pathLength,points polyline:pathLength,points rect:height,pathLength,rx,ry,width,x,y svg:height,preserveAspectRatio,viewBox,width,x,y text:dx,dy,lengthAdjust,rotate,textLength,x,y textPath:lengthAdjust,method,path,side,spacing,startOffset,textLength title tspan:dx,dy,lengthAdjust,rotate,textLength,x,y',
};
const SAFE_ATTRIBUTES = 'alignment-baseline baseline-shift clip-path clip-rule color color-interpolation cursor dir direction display displaystyle dominant-baseline fill fill-opacity fill-rule font-family font-size font-size-adjust font-stretch font-style font-variant font-weight lang letter-spacing marker-end marker-mid marker-start mathbackground mathcolor mathsize opacity paint-order pointer-events scriptlevel shape-rendering stop-color stop-opacity stroke stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width text-anchor text-decoration text-overflow text-rendering title transform transform-origin unicode-bidi vector-effect visibility white-space word-spacing writing-mode';

const plainName = (name) => ({ name, namespace: null });
const sameName = (a) => (b) => a.name === b.name && a.namespace === b.namespace;
const hasName = (l, a) => !!l && l.some(sameName(a));
const dropName = (l, a) => { const i = l ? l.findIndex(sameName(a)) : -1; if (i >= 0) l.splice(i, 1); return i >= 0; };
const isDataName = (a) => a.namespace === null && a.name.startsWith('data-');
const isRepeated = (l) => new Set(l.map((a) => `${a.namespace ?? ''}\n${a.name}`)).size !== l.length;
const compareNames = (a, b) => {
  const x = a.namespace, y = b.namespace;
  if (x !== y) return x === null ? -1 : y === null ? 1 : x < y ? -1 : 1;
  return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
};
const sortedNames = (l) => l.map(copyName).sort(compareNames);
const copyName = (a) => {
  const r = { name: a.name, namespace: a.namespace };
  if (a.attributes) r.attributes = a.attributes.map(copyName);
  if (a.removeAttributes) r.removeAttributes = a.removeAttributes.map(copyName);
  return r;
};
const copyConfig = (c) => {
  const r = {};
  for (const k in c) r[k] = !Array.isArray(c[k]) ? c[k] : /Processing|processing/.test(k) ? c[k].map((p) => ({ target: p.target })) : c[k].map(copyName);
  return r;
};

/** What a page gives as a name, with the namespace it has if none is given. */
const readName = (v, usual, what) => {
  if (typeof v !== 'object' && !callable(v) || v === null) return { name: `${v}`, namespace: usual };
  const name = v.name, namespace = v.namespace;
  if (name === undefined) throw new TypeError(`Failed to read the 'name' property from '${what}': Required member is undefined.`);
  return { name: `${name}`, namespace: namespace === undefined ? usual : namespace === null || `${namespace}` === '' ? null : `${namespace}` };
};
const readAttribute = (v) => readName(v, null, 'SanitizerAttributeNamespace');
const readElement = (v) => readName(v, HTML_NS, 'SanitizerElementNamespace');
const readRule = (v) => {
  const isObject = typeof v === 'object' && v !== null || callable(v);
  const attributes = isObject ? v.attributes : undefined, own = attributes === undefined ? undefined : sequence(attributes).map(readAttribute);
  const r = readName(v, HTML_NS, 'SanitizerElementNamespaceWithAttributes');
  const removed = isObject ? v.removeAttributes : undefined;
  if (own) r.attributes = own;
  if (removed !== undefined) r.removeAttributes = sequence(removed).map(readAttribute);
  if (!r.attributes && !r.removeAttributes) r.removeAttributes = [];
  return r;
};
const readTarget = (v) => {
  if (typeof v !== 'object' && !callable(v) || v === null) return { target: `${v}` };
  if (v.target === undefined) throw new TypeError("Failed to read the 'target' property from 'SanitizerProcessingInstruction': Required member is undefined.");
  return { target: `${v.target}` };
};
const CONFIG = {
  attributes: readAttribute, comments: Boolean, dataAttributes: Boolean, elements: readRule, javascriptURLs: Boolean, processingInstructions: readTarget,
  removeAttributes: readAttribute, removeElements: readElement, removeProcessingInstructions: readTarget, replaceWithChildrenElements: readElement,
};
/** Reads a `SanitizerConfig`. */
const readConfig = (v) => {
  const r = {};
  if (v === undefined || v === null) return r;
  for (const k in CONFIG) {
    const x = v[k];
    if (x !== undefined) r[k] = CONFIG[k] === Boolean ? !!x : sequence(x).map(CONFIG[k]);
  }
  return r;
};
let safeConfig;
const defaultConfig = () => {
  safeConfig ??= {
    elements: Object.entries(SAFE).flatMap(([namespace, l]) => l.split(' ').map((e) => {
      const [name, own] = e.split(':');
      return { name, namespace, attributes: own ? own.split(',').map(plainName) : [] };
    })),
    processingInstructions: [],
    attributes: SAFE_ATTRIBUTES.split(' ').map(plainName),
    comments: false, dataAttributes: false, javascriptURLs: false,
  };
  return copyConfig(safeConfig);
};
const isWhole = (a) => [['html', HTML_NS], ['svg', SVG_NS], ['math', MATH_NS]].some(([name, namespace]) => sameName(a)({ name, namespace }));
const isValidConfig = (c) => {
  const E = c.elements, A = c.attributes, R = c.removeAttributes, W = c.replaceWithChildrenElements;
  if (E && c.removeElements || c.processingInstructions && c.removeProcessingInstructions || A && R) return false;
  for (const l of [E, c.removeElements, W, A, R]) if (l && isRepeated(l)) return false;
  const targets = c.processingInstructions ?? c.removeProcessingInstructions;
  if (new Set(targets.map((p) => p.target)).size !== targets.length) return false;
  if (W?.some((e) => isWhole(e) || hasName(E ?? c.removeElements, e))) return false;
  for (const e of E ?? []) {
    const own = e.attributes, no = e.removeAttributes;
    if (own && isRepeated(own) || no && isRepeated(no)) return false;
    if (own?.some((a) => hasName(A ?? R, a) || c.dataAttributes && isDataName(a))) return false;
    if (A ? no?.some((a) => !hasName(A, a)) : own && no || no?.some((a) => hasName(R, a))) return false;
  }
  return A ? !(c.dataAttributes && A.some(isDataName)) : c.dataAttributes === undefined;
};
/** Fills in what a configuration leaves out, and checks it. */
const completeConfig = (c, permissive) => {
  if (!c.elements && !c.removeElements) c.removeElements = [];
  if (!c.attributes && !c.removeAttributes) c.removeAttributes = [];
  if (!c.processingInstructions && !c.removeProcessingInstructions) c[permissive ? 'removeProcessingInstructions' : 'processingInstructions'] = [];
  c.comments ??= permissive;
  if (c.attributes) c.dataAttributes ??= permissive;
  c.javascriptURLs ??= permissive;
  if (!isValidConfig(c)) throw new TypeError('The sanitizer configuration is not valid.');
  return c;
};
const removeElementFrom = (c, e) => {
  const changed = dropName(c.replaceWithChildrenElements, e);
  if (c.elements) return dropName(c.elements, e) || changed;
  if (hasName(c.removeElements, e)) return changed;
  c.removeElements.push(e);
  return true;
};
const removeAttributeFrom = (c, a) => {
  if (c.attributes) {
    let changed = dropName(c.attributes, a);
    for (const e of c.elements ?? []) {
      if (dropName(e.attributes, a)) changed = true;
      dropName(e.removeAttributes, a);
    }
    return changed;
  }
  if (hasName(c.removeAttributes, a)) return false;
  for (const e of c.elements ?? []) { dropName(e.attributes, a); dropName(e.removeAttributes, a); }
  c.removeAttributes.push(a);
  return true;
};
let handlerNames;
const removeUnsafeFrom = (c) => {
  let changed = false;
  for (const name of ['base', 'embed', 'frame', 'iframe', 'object', 'script']) if (removeElementFrom(c, { name, namespace: HTML_NS })) changed = true;
  for (const name of ['script', 'use']) if (removeElementFrom(c, { name, namespace: SVG_NS })) changed = true;
  handlerNames ??= N.handlerNames().map((n) => `on${n}`);
  for (const name of handlerNames) if (removeAttributeFrom(c, plainName(name))) changed = true;
  if (c.javascriptURLs) { c.javascriptURLs = false; changed = true; }
  return changed;
};

const sanitizerConfigs = new WeakMap();
const configOf = (s) => { const c = sanitizerConfigs.get(s); if (!c) throw new TypeError('Illegal invocation'); return c; };
const checkPreset = (v, what) => { if (`${v}` !== 'default') throw new TypeError(`${what}The provided value '${v}' is not a valid enum value of type SanitizerPresets.`); };
const isDictionary = (v) => v === undefined || v === null || typeof v === 'object' || callable(v);
class Sanitizer {
  constructor(configuration = 'default') {
    const what = "Failed to construct 'Sanitizer': ";
    if (!isDictionary(configuration)) checkPreset(configuration, what);
    sanitizerConfigs.set(this, isDictionary(configuration) ? completeConfig(readConfig(configuration), true) : defaultConfig());
  }
  get() {
    const c = configOf(this), r = {};
    const byTarget = (l) => l.map((p) => ({ target: p.target })).sort((a, b) => (a.target < b.target ? -1 : a.target > b.target ? 1 : 0));
    if (c.attributes) r.attributes = sortedNames(c.attributes);
    r.comments = c.comments;
    if (c.dataAttributes !== undefined) r.dataAttributes = c.dataAttributes;
    if (c.elements) {
      r.elements = sortedNames(c.elements);
      for (const e of r.elements) { e.attributes?.sort(compareNames); e.removeAttributes?.sort(compareNames); }
    }
    r.javascriptURLs = c.javascriptURLs;
    if (c.processingInstructions) r.processingInstructions = byTarget(c.processingInstructions);
    if (c.removeAttributes) r.removeAttributes = sortedNames(c.removeAttributes);
    if (c.removeElements) r.removeElements = sortedNames(c.removeElements);
    if (c.removeProcessingInstructions) r.removeProcessingInstructions = byTarget(c.removeProcessingInstructions);
    if (c.replaceWithChildrenElements) r.replaceWithChildrenElements = sortedNames(c.replaceWithChildrenElements);
    return r;
  }
  allowElement(element) {
    need(arguments, 1, 'allowElement', 'Sanitizer');
    const c = configOf(this), e = readRule(element), once = (l) => l.filter((a, i) => l.findIndex(sameName(a)) === i);
    if (!c.elements) {
      if (e.attributes || e.removeAttributes?.length) return false;
      const changed = dropName(c.replaceWithChildrenElements, e);
      return dropName(c.removeElements, e) || changed;
    }
    const changed = dropName(c.replaceWithChildrenElements, e);
    if (c.attributes) {
      if (e.attributes) e.attributes = once(e.attributes).filter((a) => !hasName(c.attributes, a) && !(c.dataAttributes && isDataName(a)));
      if (e.removeAttributes) e.removeAttributes = once(e.removeAttributes).filter((a) => hasName(c.attributes, a));
    } else {
      if (e.attributes) {
        e.attributes = once(e.attributes).filter((a) => !hasName(e.removeAttributes, a) && !hasName(c.removeAttributes, a));
        delete e.removeAttributes;
      }
      if (e.removeAttributes) e.removeAttributes = once(e.removeAttributes).filter((a) => !hasName(c.removeAttributes, a));
    }
    const old = c.elements.find(sameName(e));
    if (old) {
      const same = (a, b) => (a === undefined) === (b === undefined) && (!a || a.length === b.length && a.every((x) => hasName(b, x)));
      if (same(old.attributes, e.attributes) && same(old.removeAttributes, e.removeAttributes)) return changed;
      dropName(c.elements, e);
    }
    c.elements.push(e);
    return true;
  }
  removeElement(element) { need(arguments, 1, 'removeElement', 'Sanitizer'); return removeElementFrom(configOf(this), readElement(element)); }
  replaceElementWithChildren(element) {
    need(arguments, 1, 'replaceElementWithChildren', 'Sanitizer');
    const c = configOf(this), e = readElement(element);
    if (isWhole(e)) return false;
    let changed = dropName(c.elements, e);
    if (dropName(c.removeElements, e)) changed = true;
    if (hasName(c.replaceWithChildrenElements, e)) return changed;
    (c.replaceWithChildrenElements ??= []).push(e);
    return true;
  }
  allowProcessingInstruction(pi) {
    need(arguments, 1, 'allowProcessingInstruction', 'Sanitizer');
    const c = configOf(this), p = readTarget(pi), l = c.processingInstructions ?? c.removeProcessingInstructions, i = l.findIndex((x) => x.target === p.target);
    if (l === c.processingInstructions) { if (i < 0) l.push(p); return i < 0; }
    if (i >= 0) l.splice(i, 1);
    return i >= 0;
  }
  removeProcessingInstruction(pi) {
    need(arguments, 1, 'removeProcessingInstruction', 'Sanitizer');
    const c = configOf(this), p = readTarget(pi), l = c.removeProcessingInstructions ?? c.processingInstructions, i = l.findIndex((x) => x.target === p.target);
    if (l === c.removeProcessingInstructions) { if (i < 0) l.push(p); return i < 0; }
    if (i >= 0) l.splice(i, 1);
    return i >= 0;
  }
  allowAttribute(attribute) {
    need(arguments, 1, 'allowAttribute', 'Sanitizer');
    const c = configOf(this), a = readAttribute(attribute);
    if (!c.attributes) return dropName(c.removeAttributes, a);
    if (c.dataAttributes && isDataName(a) || hasName(c.attributes, a)) return false;
    for (const e of c.elements ?? []) dropName(e.attributes, a);
    c.attributes.push(a);
    return true;
  }
  removeAttribute(attribute) { need(arguments, 1, 'removeAttribute', 'Sanitizer'); return removeAttributeFrom(configOf(this), readAttribute(attribute)); }
  setComments(allow) {
    need(arguments, 1, 'setComments', 'Sanitizer');
    const c = configOf(this), changed = c.comments !== !!allow;
    c.comments = !!allow;
    return changed;
  }
  setDataAttributes(allow) {
    need(arguments, 1, 'setDataAttributes', 'Sanitizer');
    const c = configOf(this);
    if (!c.attributes || c.dataAttributes === !!allow) return false;
    if (allow) {
      for (const e of c.elements ?? []) if (e.attributes) e.attributes = e.attributes.filter((a) => !isDataName(a));
      c.attributes = c.attributes.filter((a) => !isDataName(a));
    }
    c.dataAttributes = !!allow;
    return true;
  }
  setJavascriptURLs(allow) {
    need(arguments, 1, 'setJavascriptURLs', 'Sanitizer');
    const c = configOf(this), changed = c.javascriptURLs !== !!allow;
    c.javascriptURLs = !!allow;
    return changed;
  }
  removeUnsafe() { return removeUnsafeFrom(configOf(this)); }
}
expose('Sanitizer', Sanitizer);

// ---- parsing into a place ------------------------------------------------

/** Writes a configuration for the parser. */
const packConfig = (c) => {
  const names = (l) => (l ? `+${l.map((a) => `${a.namespace ?? ''}\x05${a.name}`).join('\x04')}` : '');
  const targets = c.processingInstructions ?? c.removeProcessingInstructions;
  return [
    `${c.comments ? 'c' : ''}${c.dataAttributes ? 'd' : ''}${c.javascriptURLs ? 'j' : ''}`,
    c.elements ? `+${c.elements.map((e) => [`${e.namespace ?? ''}\x05${e.name}`, names(e.attributes), names(e.removeAttributes)].join('\x03')).join('\x02')}` : '',
    names(c.removeElements), names(c.replaceWithChildrenElements), names(c.attributes), names(c.removeAttributes),
    `${c.processingInstructions ? '+' : '-'}${targets.map((p) => p.target).join('\x04')}`,
  ].join('\x01');
};
let safeKey;
const parserOptions = new WeakMap();
class TrustedHTMLParserOptions { constructor(key = 0) { secret(key); } }
expose('TrustedHTMLParserOptions', TrustedHTMLParserOptions);
/** Reads the options of a method; those of a policy stay as they are. */
const readMarkupOptions = (o, safe) => {
  if (!safe && parserOptions.has(o)) return o;
  if (!isDictionary(o)) throw new TypeError("The provided value is not of type 'SetHTMLUnsafeOptions'.");
  const r = {};
  if (!safe && o?.runScripts !== undefined) r.runScripts = !!o.runScripts;
  const s = o?.sanitizer;
  if (s === undefined) return r;
  if (typeof s === 'object' && sanitizerConfigs.has(s)) r.sanitizer = s;
  else if (isDictionary(s)) r.sanitizer = readConfig(s);
  else { checkPreset(s, "Failed to read the 'sanitizer' property: "); r.sanitizer = 'default'; }
  return r;
};
const configFrom = (s, permissive) => (s === 'default' ? defaultConfig() : completeConfig(copyConfig(sanitizerConfigs.get(s) ?? s), permissive));
/** The configuration for the parser, if there is one, and whether scripts run. */
const settleOptions = (o, safe) => {
  const vetted = parserOptions.get(o);
  if (vetted) return vetted;
  if (safe && (o.sanitizer ?? 'default') === 'default') {
    if (!safeKey) { const c = defaultConfig(); removeUnsafeFrom(c); safeKey = packConfig(c); }
    return { key: safeKey, runs: false };
  }
  if (o.sanitizer === undefined) return { key: null, runs: !!o.runScripts };
  const c = configFrom(o.sanitizer, !safe);
  if (safe) removeUnsafeFrom(c);
  return { key: packConfig(c), runs: !!o.runScripts };
};
const vettedOptions = (value) => {
  const o = readMarkupOptions(value, false), x = new TrustedHTMLParserOptions(SECRET);
  parserOptions.set(x, parserOptions.get(o) ?? settleOptions(o, false));
  return x;
};
/** What a policy is asked about. */
const policyArgument = (o) => {
  const r = { runScripts: !!o.runScripts };
  if (o.sanitizer !== undefined) { r.sanitizer = new Sanitizer(); sanitizerConfigs.set(r.sanitizer, configFrom(o.sanitizer, true)); }
  return r;
};
extend(TrustedTypePolicy.prototype, {
  createParserOptions(options = {}, ...args) {
    const o = readMarkupOptions(options, false), p = policyOf(this);
    if (!callable(p.options.createParserOptions))
      throw new TypeError(`Failed to execute 'createParserOptions' on 'TrustedTypePolicy': Policy ${p.name}'s TrustedTypePolicyOptions did not specify a 'createParserOptions' member.`);
    const r = Reflect.apply(p.options.createParserOptions, undefined, [policyArgument(parserOptions.has(o) ? {} : o), ...args]);
    if (r === null || r === undefined) throw new TypeError("Failed to execute 'createParserOptions' on 'TrustedTypePolicy': The policy gave no options.");
    return vettedOptions(r);
  },
});
/** Lets the default policy decide on options. */
const compliantOptions = (o, must, sink, own = true) => {
  if (parserOptions.has(o) || !N.trustedState()) return o;
  const f = defaultPolicy?.[1].options.createParserOptions;
  const s = o.sanitizer, vet = own && (o.runScripts || s !== undefined && (s === 'default' || sanitizerConfigs.has(s) || Object.keys(s).length > 0));
  const refuse = () => { if (N.untrusted(sink, '')) throw new TypeError("This document requires 'TrustedHTMLParserOptions' assignment. The action has been blocked."); return o; };
  if (!callable(f)) return must || vet ? refuse() : o;
  const r = Reflect.apply(f, undefined, [policyArgument(o), 'TrustedHTMLParserOptions', sink]);
  return r === null || r === undefined ? refuse() : vettedOptions(r);
};
const compliantMarkup = (html, o, sink, own = true) => {
  o = compliantOptions(o, false, sink, own);
  return [parserOptions.has(o) ? isTrusted('TrustedHTML', html) ? trustedData.get(html)[1] : `${html}` : trustedText('TrustedHTML', html, sink), o];
};
/** For properties like `innerHTML`: the text, the configuration and whether scripts run. */
register('trustMarkup', (html, sink, runScripts) => {
  if (!callable(defaultPolicy?.[1].options.createParserOptions)) return [trustedText('TrustedHTML', html, sink), null, !!runScripts];
  const [text, o] = compliantMarkup(html, { runScripts: !!runScripts }, sink, false), { key, runs } = settleOptions(o, false);
  return [text, key, runs];
});

const markupStreams = new Map();
register('streamEnded', (id, name) => {
  const s = markupStreams.get(id);
  if (!s) return;
  markupStreams.delete(id);
  if (name === null) return s.closed?.resolve();
  const e = error(name, 'The place that HTML was streamed into has changed.');
  s.closed?.reject(e);
  s.controller.error(e);
});
const streamMarkup = (node, how, o, safe) => {
  N.markupSpot(node, how, safe, true);
  const { key, runs } = settleOptions(o, safe);
  const id = N.streamHTML(node, how, key, runs), s = {};
  const settled = (name) => { if (typeof name === 'string') { markupStreams.delete(id); throw error(name, 'The place that HTML is streamed into has changed.'); } return name; };
  markupStreams.set(id, s);
  return new WritableStream({
    start(controller) { s.controller = controller; },
    write(chunk) { let text; try { text = `${chunk}`; } catch (e) { N.streamAbort(id); throw e; } settled(N.streamWrite(id, text)); },
    close() {
      s.closed = Promise.withResolvers();
      if (settled(N.streamClose(id))) { markupStreams.delete(id); return undefined; }
      return s.closed.promise;
    },
    abort() { N.streamAbort(id); markupStreams.delete(id); },
  });
};

{
  const upper = (s) => s && s[0].toUpperCase() + s.slice(1);
  const methods = (owner, isOwn, hows) => {
    const members = {};
    for (const how of hows) {
      const safe = `${how}HTML`, unsafe = `${safe}Unsafe`, stream = `stream${how === 'set' ? '' : upper(how)}HTML`;
      const check = (x) => { if (!isOwn(x)) throw new TypeError('Illegal invocation'); };
      Object.assign(members, {
        [safe](html, options = {}) {
          check(this); need(arguments, 1, safe, owner);
          html = `${html}`;
          const o = readMarkupOptions(options, true);
          if (!N.markupSpot(this, how, true)) return;
          const { key } = settleOptions(o, true);
          N.insertHTML(this, how, html, key, false, true);
        },
        [unsafe](html, options = {}) {
          check(this); need(arguments, 1, unsafe, owner);
          if (!isTrusted('TrustedHTML', html)) html = `${html}`;
          const [text, o] = compliantMarkup(html, readMarkupOptions(options, false), `${owner} ${unsafe}`);
          if (!N.markupSpot(this, how)) return;
          const { key, runs } = settleOptions(o, false);
          N.insertHTML(this, how, text, key, runs, false);
        },
        [stream](options = {}) { check(this); return streamMarkup(this, how, readMarkupOptions(options, true), true); },
        [`${stream}Unsafe`](options = {}) {
          check(this);
          return streamMarkup(this, how, compliantOptions(readMarkupOptions(options, false), true, `${owner} ${stream}Unsafe`), false);
        },
      });
    }
    return members;
  };
  const inside = ['set', 'append', 'prepend'], around = ['before', 'after', 'replaceWith'];
  extend(Element.prototype, methods('Element', (x) => x instanceof Element, inside));
  // Nobody listens to announcements yet.
  extend(Element.prototype, {
    startViewTransition(callbackOptions = {}) {
      if (N.nodeKind(this) !== 1) throw new TypeError('Illegal invocation');
      return lazily(9).start(this.ownerDocument, this, "Failed to execute 'startViewTransition' on 'Element'", callbackOptions);
    },
    get activeViewTransition() {
      if (N.nodeKind(this) !== 1) throw new TypeError('Illegal invocation');
      return N.anim('moves') ? lazily(9).activeOf(this === document.documentElement ? null : this) : null;
    },
  });
  for (const [name, C] of [['Element', Element], ['Document', Document]]) extend(C.prototype, { ariaNotify(announcement, options = undefined) {
    if (!(this instanceof C)) throw new TypeError('Illegal invocation');
    need(arguments, 1, 'ariaNotify', name); `${announcement}`;
    if (options !== undefined && options !== null && typeof options !== 'object' && typeof options !== 'function') throw new TypeError(`Failed to execute 'ariaNotify' on '${name}': The provided value is not of type 'AriaNotificationOptions'.`);
    const p = options?.priority;
    if (p !== undefined && !['normal', 'high'].includes(`${p}`)) throw new TypeError(`Failed to execute 'ariaNotify' on '${name}': Failed to read the 'priority' property from 'AriaNotificationOptions': The provided value '${p}' is not a valid enum value of type AriaNotificationPriority.`);
  } });
  extend(ShadowRoot.prototype, methods('ShadowRoot', (x) => x instanceof ShadowRoot, inside));
  for (const c of [Element, CharacterData]) extend(c.prototype, methods('Node', (x) => x instanceof c, around));
}
extend(Document, {
  parseHTML(html, options = {}) {
    need(arguments, 1, 'parseHTML', 'Document');
    html = `${html}`;
    return N.parseHTML(html, true, settleOptions(readMarkupOptions(options, true), true).key);
  },
  parseHTMLUnsafe(html, options = {}) {
    need(arguments, 1, 'parseHTMLUnsafe', 'Document');
    if (!isTrusted('TrustedHTML', html)) html = `${html}`;
    // Scripts never run here, so that is no option.
    const given = readMarkupOptions(options, false);
    if (!parserOptions.has(given)) delete given.runScripts;
    const [text, o] = compliantMarkup(html, given, 'Document parseHTMLUnsafe');
    return N.parseHTML(text, true, settleOptions(o, false).key);
  },
});

// ---- attributes of processing instructions -------------------------------

const attributesIn = (pi) => { const l = N.piAttributes(pi), m = new Map(); for (let i = 0; i < l.length; i += 2) m.set(l[i], l[i + 1]); return m; };
const ESCAPED = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' };
const writeAttributes = (pi, m) => { pi.data = [...m].map(([k, v]) => `${k}="${v.replace(/[&<>"]/g, (c) => ESCAPED[c])}"`).join(' '); };
const goodName = (name, method) => {
  if (!name || /[\0\t\n\f\r />=]/.test(name)) throw error('InvalidCharacterError', `Failed to execute '${method}' on 'ProcessingInstruction': '${name}' is not a valid attribute name.`);
};
extend(cls('ProcessingInstruction').prototype, {
  get sheet() { N.piAttributes(this); return null; },
  getAttribute(name) { need(arguments, 1, 'getAttribute', 'ProcessingInstruction'); return attributesIn(this).get(`${name}`) ?? null; },
  getAttributeNames() { return [...attributesIn(this).keys()]; },
  hasAttribute(name) { need(arguments, 1, 'hasAttribute', 'ProcessingInstruction'); return attributesIn(this).has(`${name}`); },
  hasAttributes() { return attributesIn(this).size > 0; },
  removeAttribute(name) { need(arguments, 1, 'removeAttribute', 'ProcessingInstruction'); const m = attributesIn(this); if (m.delete(`${name}`)) writeAttributes(this, m); },
  setAttribute(name, value) {
    need(arguments, 2, 'setAttribute', 'ProcessingInstruction');
    name = `${name}`; value = `${value}`;
    goodName(name, 'setAttribute');
    writeAttributes(this, attributesIn(this).set(name, value));
  },
  toggleAttribute(name, force = undefined) {
    need(arguments, 1, 'toggleAttribute', 'ProcessingInstruction');
    name = `${name}`;
    goodName(name, 'toggleAttribute');
    const m = attributesIn(this), on = force === undefined ? !m.has(name) : !!force;
    if (on === m.has(name)) return;
    if (on) m.set(name, ''); else m.delete(name);
    writeAttributes(this, m);
  },
});
