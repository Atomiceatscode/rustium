
// ---- reports -------------------------------------------------------------

const REPORT_TYPES = new Set(['csp-violation', 'integrity-violation', 'deprecation', 'intervention', 'permissions-policy-violation', 'scripting-policy-violation']);
const reportWatchers = new Set(), pastReports = new Map();
let reportsDue = false;
const wantsReport = (o, type) => { const t = o.options.types; return t === null ? type !== 'csp-hash' : t.includes(type); };
const queueReport = (o, r) => {
  if (!wantsReport(o, r.type)) return;
  o.records.push(r);
  if (reportsDue) return;
  reportsDue = true;
  setTimeout(() => {
    reportsDue = false;
    const due = [...reportWatchers].filter((o) => o.records.length).map((o) => { const l = o.records; o.records = []; return [o, l]; });
    for (const [o, l] of due) try { Reflect.apply(o.f, o.self, [l, o.self]); } catch (e) { reportError(e); }
  });
};
class ReportingObserver {
  #o;
  constructor(callback, options = {}) {
    need(arguments, 1, 'constructor', 'ReportingObserver');
    if (!callable(callback)) throw new TypeError("Failed to construct 'ReportingObserver': parameter 1 is not of type 'Function'.");
    this.#o = { f: callback, self: this, options: { types: options?.types === undefined ? null : [...options.types].map(String), buffered: !!options?.buffered }, records: [] };
  }
  observe() {
    const o = this.#o;
    reportWatchers.add(o);
    if (!o.options.buffered) return;
    o.options.buffered = false;
    for (const l of pastReports.values()) for (const r of l) queueReport(o, r);
  }
  disconnect() { reportWatchers.delete(this.#o); this.#o.records = []; }
  takeRecords() { const l = this.#o.records; this.#o.records = []; return l; }
}
expose('ReportingObserver', ReportingObserver);

/** The addresses that the `Reporting-Endpoints` header names. */
const endpoints = () => {
  const l = new Map(), [text, base, old] = N.endpoints();
  try {
    for (const g of old ? JSON.parse(`[${old}]`) : []) {
      const p = N.url(g.endpoints[0].url, base);
      if (p && /^https?:$/.test(p[PROTOCOL]) && g.max_age > 0) l.set(g.group ?? 'default', p);
    }
  } catch {}
  for (const m of text.matchAll(/(?:^|,)\s*([a-z*][\w\-.*]*)\s*=\s*"([^"]*)"/g)) {
    const p = N.url(m[2], base);
    if (p && /^https:$|^http:$/.test(p[PROTOCOL])) l.set(m[1], p);
  }
  return l;
};
/** What reports of some types have inside. */
const REPORT_BODIES = {};
{
  const kept = new WeakMap();
  class ReportBody { constructor(key = 0) { secret(key); } toJSON() { const d = kept.get(this); if (!d) throw new TypeError('Illegal invocation'); return { ...d }; } }
  expose('ReportBody', ReportBody);
  const body = (type, name, keys) => {
    const C = { [name]: class extends ReportBody { constructor(key = 0) { secret(key); super(SECRET); } } }[name];
    for (const k of keys.split(' ')) extend(C.prototype, { get [k]() { const d = kept.get(this); if (!d) throw new TypeError('Illegal invocation'); return d[k]; } });
    expose(name, C);
    REPORT_BODIES[type] = (d) => { const o = new C(SECRET); kept.set(o, d); return o; };
  };
  body('csp-violation', 'CSPViolationReportBody', 'documentURL referrer blockedURL effectiveDirective originalPolicy sourceFile sample disposition statusCode lineNumber columnNumber');
  body('integrity-violation', 'IntegrityViolationReportBody', 'documentURL blockedURL destination reportOnly');
}
const toJson = (v) => new TextEncoder().encode(JSON.stringify(v));
let outgoing = [];
/** Tells observers of something, and the endpoints with these names. */
const giveReport = (type, body, groups = [], observed = true) => {
  body = REPORT_BODIES[type]?.(body) ?? body;
  const url = N.url(N.pageUrl())[HREF].split('#')[0], r = { body, type, url };
  if (observed) {
    const l = pastReports.get(type) ?? [];
    pastReports.set(type, l);
    l.push(r);
    if (l.length > 100) l.shift();
    for (const o of reportWatchers) queueReport(o, r);
  }
  if (!groups.length) return;
  const known = endpoints();
  for (const g of groups) if (known.has(g)) outgoing.push([known.get(g), { ...r, at: Date.now() }]);
  if (outgoing.length) setTimeout(sendReports, 100);
};
const sendReports = () => {
  const by = new Map();
  for (const [p, r] of outgoing) { if (!by.has(p[HREF])) by.set(p[HREF], [p, []]); by.get(p[HREF])[1].push(r); }
  outgoing = [];
  for (const [parts, l] of by.values()) {
    const body = toJson(l.map(({ at, type, url, body }) => ({ age: Date.now() - at, body, type, url, user_agent: N.userAgent() })));
    load({ parts, method: 'POST', headers: [['content-type', 'application/reports+json']], body, mode: 'cors', credentials: 'same-origin', quiet: true, destination: 'report' }, () => {});
  }
};
register('testReport', (message, group = 'default') => giveReport('test', { message }, [group]));

// ---- content security policy --------------------------------------------

const VIOLATION = { documentURI: '', referrer: '', blockedURI: '', violatedDirective: '', effectiveDirective: '', originalPolicy: '', sourceFile: '', sample: '', disposition: 'enforce', statusCode: 0, lineNumber: 0, columnNumber: 0 };
class SecurityPolicyViolationEvent extends Event {
  #v;
  constructor(type, init = {}) {
    need(arguments, 1, 'constructor', 'SecurityPolicyViolationEvent');
    super(type, init);
    init ??= {};
    this.#v = { ...VIOLATION };
    for (const [k, d] of Object.entries(VIOLATION)) if (init[k] !== undefined) this.#v[k] = typeof d === 'number' ? init[k] >>> 0 : `${init[k]}`;
    if (!['enforce', 'report'].includes(this.#v.disposition)) throw new TypeError(`Failed to construct 'SecurityPolicyViolationEvent': The provided value '${init.disposition}' is not a valid enum value of type SecurityPolicyViolationEventDisposition.`);
  }
  get documentURI() { return this.#v.documentURI; }
  get referrer() { return this.#v.referrer; }
  get blockedURI() { return this.#v.blockedURI; }
  get violatedDirective() { return this.#v.violatedDirective; }
  get effectiveDirective() { return this.#v.effectiveDirective; }
  get originalPolicy() { return this.#v.originalPolicy; }
  get sourceFile() { return this.#v.sourceFile; }
  get sample() { return this.#v.sample; }
  get disposition() { return this.#v.disposition; }
  get statusCode() { return this.#v.statusCode; }
  get lineNumber() { return this.#v.lineNumber; }
  get columnNumber() { return this.#v.columnNumber; }
}
expose('SecurityPolicyViolationEvent', SecurityPolicyViolationEvent);
register('unwelcome', (type, blockedURL, destination, group, enforced) => giveReport('coep', { type, blockedURL, destination, disposition: enforced ? 'enforce' : 'reporting' }, group ? [group] : []));
register('unruly', (potential, featureId, disposition, group, at, message) => {
  const place = potential ? { allowAttribute: at[0], srcAttribute: at[1] } : { sourceFile: at[0] ?? null, lineNumber: at[1] ?? null, columnNumber: at[2] ?? null };
  giveReport(potential ? 'potential-permissions-policy-violation' : 'permissions-policy-violation', { ...place, featureId, disposition, message }, group ? [group] : []);
});
register('violated', (node, reportOnly, directive, blockedURI, originalPolicy, sample, documentURI, referrer, sourceFile, group, reports, lineNumber, columnNumber, statusCode, integrity) => {
  const groups = group ? group.split(' ') : [];
  if (integrity) return giveReport('integrity-violation', { documentURL: documentURI, blockedURL: blockedURI, destination: directive, reportOnly }, groups);
  const disposition = reportOnly ? 'report' : 'enforce';
  const init = { documentURI, referrer, blockedURI, violatedDirective: directive, effectiveDirective: directive, originalPolicy, sourceFile, sample, disposition, statusCode, lineNumber, columnNumber };
  N.fire(node ?? global.document ?? global, new SecurityPolicyViolationEvent('securitypolicyviolation', { ...init, bubbles: true, composed: true }));
  giveReport('csp-violation', { documentURL: documentURI, referrer, blockedURL: blockedURI, effectiveDirective: directive, originalPolicy, sourceFile: sourceFile || null, sample, disposition, statusCode, lineNumber: lineNumber || null, columnNumber: columnNumber || null }, groups);
  if (!reports.length) return;
  const report = { 'document-uri': documentURI, referrer, 'violated-directive': directive, 'effective-directive': directive, 'original-policy': originalPolicy, disposition, 'blocked-uri': blockedURI, 'status-code': statusCode, 'script-sample': sample };
  if (sourceFile) Object.assign(report, { 'source-file': sourceFile, 'line-number': lineNumber, 'column-number': columnNumber });
  for (const u of reports) {
    const parts = N.resolve(u);
    if (parts) load({ parts, method: 'POST', headers: [['content-type', 'application/csp-report']], body: toJson({ 'csp-report': report }), mode: 'no-cors', credentials: 'same-origin', quiet: true }, () => {});
  }
});

// ---- trusted types -------------------------------------------------------

const trustedData = new WeakMap();
const trustedClass = (name) => {
  const c = { [name]: class { constructor(...k) { secret(k[0]); } toString() { return trustedOf(this, name); } toJSON() { return trustedOf(this, name); } } }[name];
  expose(name, c);
  return c;
};
const trustedOf = (x, name) => { const d = trustedData.get(x); if (!d || d[0] !== name) throw new TypeError('Illegal invocation'); return d[1]; };
const TRUSTED = { TrustedHTML: trustedClass('TrustedHTML'), TrustedScript: trustedClass('TrustedScript'), TrustedScriptURL: trustedClass('TrustedScriptURL') };
const trust = (kind, text) => { const x = new TRUSTED[kind](SECRET); trustedData.set(x, [kind, text]); return x; };
const isTrusted = (kind, x) => typeof x === 'object' && x !== null && trustedData.get(x)?.[0] === kind;

let defaultPolicy = null;
const policyNames = new Set();
/** What a function of a policy makes of a value. */
const policyValue = (p, kind, value, args, must) => {
  const f = p.options[`create${kind.slice(7)}`];
  if (!callable(f)) {
    if (must) throw new TypeError(`Failed to execute 'create${kind.slice(7)}' on 'TrustedTypePolicy': Policy ${p.name}'s TrustedTypePolicyOptions did not specify a 'create${kind.slice(7)}' member.`);
    return null;
  }
  return Reflect.apply(f, undefined, [value, ...args]);
};
const asText = (kind, v) => { const s = v === null || v === undefined ? '' : `${v}`; return kind === 'TrustedScriptURL' ? usv(s) : s; };
let policyOf;
class TrustedTypePolicy {
  #p;
  constructor(key = 0, p) { secret(key); this.#p = p; }
  static { policyOf = (x) => x.#p; }
  get name() { return this.#p.name; }
  createHTML(input, ...args) { need(arguments, 1, 'createHTML', 'TrustedTypePolicy'); return trust('TrustedHTML', asText('TrustedHTML', policyValue(this.#p, 'TrustedHTML', `${input}`, args, true))); }
  createScript(input, ...args) { need(arguments, 1, 'createScript', 'TrustedTypePolicy'); return trust('TrustedScript', asText('TrustedScript', policyValue(this.#p, 'TrustedScript', `${input}`, args, true))); }
  createScriptURL(input, ...args) { need(arguments, 1, 'createScriptURL', 'TrustedTypePolicy'); return trust('TrustedScriptURL', asText('TrustedScriptURL', policyValue(this.#p, 'TrustedScriptURL', `${input}`, args, true))); }
}
expose('TrustedTypePolicy', TrustedTypePolicy);
class TrustedTypePolicyFactory {
  #emptyHTML = trust('TrustedHTML', ''); #emptyScript = trust('TrustedScript', '');
  constructor(key = 0) { secret(key); }
  createPolicy(name, options = {}) {
    this.#emptyHTML; need(arguments, 1, 'createPolicy', 'TrustedTypePolicyFactory');
    name = `${name}`;
    if (options !== undefined && options !== null && typeof options !== 'object' && !callable(options)) throw new TypeError("Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': The provided value is not of type 'TrustedTypePolicyOptions'.");
    const own = {};
    for (const k of ['createHTML', 'createParserOptions', 'createScript', 'createScriptURL']) {
      const f = options?.[k];
      if (f === undefined) continue;
      if (!callable(f)) throw new TypeError(`Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Failed to read the '${k}' property from 'TrustedTypePolicyOptions': The given value is not a function.`);
      own[k] = f;
    }
    if (!N.mayCreatePolicy(name, policyNames.has(name))) throw new TypeError(`Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Policy "${name}" disallowed.`);
    if (name === 'default' && defaultPolicy) throw new TypeError("Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': Policy with name \"default\" already exists.");
    const p = { name, options: own }, policy = Object.freeze(new TrustedTypePolicy(SECRET, p));
    if (name === 'default') defaultPolicy = [policy, p];
    policyNames.add(name);
    return policy;
  }
  isHTML(x) { this.#emptyHTML; need(arguments, 1, 'isHTML', 'TrustedTypePolicyFactory'); return isTrusted('TrustedHTML', x); }
  isScript(x) { this.#emptyHTML; need(arguments, 1, 'isScript', 'TrustedTypePolicyFactory'); return isTrusted('TrustedScript', x); }
  isScriptURL(x) { this.#emptyHTML; need(arguments, 1, 'isScriptURL', 'TrustedTypePolicyFactory'); return isTrusted('TrustedScriptURL', x); }
  get emptyHTML() { return this.#emptyHTML; }
  get emptyScript() { return this.#emptyScript; }
  get defaultPolicy() { this.#emptyHTML; return defaultPolicy?.[0] ?? null; }
  getAttributeType(tag, attribute, elementNs = '', attrNs = '') {
    this.#emptyHTML; need(arguments, 2, 'getAttributeType', 'TrustedTypePolicyFactory');
    return N.trustedAttribute(`${tag}`.toLowerCase(), `${attribute}`.toLowerCase(), elementNs ? `${elementNs}` : 'http://www.w3.org/1999/xhtml', attrNs ? `${attrNs}` : '');
  }
  getPropertyType(tag, property, elementNs = '') {
    this.#emptyHTML; need(arguments, 2, 'getPropertyType', 'TrustedTypePolicyFactory');
    tag = `${tag}`.toLowerCase(); property = `${property}`;
    const html = !elementNs || elementNs === 'http://www.w3.org/1999/xhtml';
    if (property === 'innerHTML' || property === 'outerHTML') return 'TrustedHTML';
    if (!html) return null;
    if (tag === 'iframe' && property === 'srcdoc') return 'TrustedHTML';
    if (tag === 'script') return property === 'src' ? 'TrustedScriptURL' : ['text', 'innerText', 'textContent'].includes(property) ? 'TrustedScript' : null;
    return null;
  }
}
expose('TrustedTypePolicyFactory', TrustedTypePolicyFactory);
const trustedTypes = new TrustedTypePolicyFactory(SECRET);
Object.defineProperty(global, 'trustedTypes', { get: { get() { return trustedTypes; } }.get, enumerable: true, configurable: true });

/** The text of a value for a place that needs a trusted one. */
const trustedText = (kind, value, sink) => {
  if (isTrusted(kind, value)) return trustedData.get(value)[1];
  const text = `${value}`;
  if (!N.trustedState()) return text;
  const made = defaultPolicy ? policyValue(defaultPolicy[1], kind, text, [kind, sink], false) : null;
  if (made !== null && made !== undefined) return asText(kind, made);
  if (N.untrusted(sink, text)) throw new TypeError(`Failed to set a property or call a function: This document requires '${kind}' assignment. The action has been blocked.`);
  return text;
};
/** What `document.write` was given. */
const writtenText = (a, name) => { const text = a.map((x) => `${x}`).join(''); return a.length && a.every((x) => isTrusted('TrustedHTML', x)) ? text : trustedText('TrustedHTML', text, `Document ${name}`); };
register('trust', trustedText);
register('codeText', (x) => (isTrusted('TrustedScript', x) ? trustedData.get(x)[1] : null));
/** The `javascript:` URL to use in place of one, if there is one. */
register('trustUrl', (url) => {
  const code = url.slice(11), sink = 'Location href';
  let made = null;
  try { made = defaultPolicy ? policyValue(defaultPolicy[1], 'TrustedScript', code, ['TrustedScript', sink], false) : null; } catch {}
  const parts = made === null || made === undefined ? null : N.url(`javascript:${asText('TrustedScript', made)}`);
  if (parts) return parts[HREF];
  return N.untrusted(sink, code) ? null : url;
});
/** What `eval` or a constructor of functions has been given: the text to run,
 * null for something that is no code, or undefined to go on. */
register('trustCode', (args, text, how) => {
  const eva = how === 0, all = args.every((a) => isTrusted('TrustedScript', a));
  if (eva && typeof args[0] !== 'string') return all ? trustedData.get(args[0])[1] : null;
  if (!N.trustedState() || all && args.length) return undefined;
  let r;
  try { r = trustedText('TrustedScript', text, eva ? 'eval' : 'Function'); } catch (e) { if (e instanceof TypeError && /assignment\. The action/.test(e.message)) throw new EvalError("Refused to evaluate a string as JavaScript because this document requires 'Trusted Type' assignment."); throw e; }
  if (r !== text) throw new EvalError('Refused to evaluate a string as JavaScript because the default policy changed it.');
  return undefined;
});
