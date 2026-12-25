(function (N, global, T) {
'use strict';
// Editing by the user and by `execCommand` (https://w3c.github.io/editing/docs/execCommand/),
// taking back what was done, cutting and pasting, and EditContext
// (https://w3c.github.io/edit-context/). `T` has what the other parts share.
const { Object, Map, WeakMap, WeakSet, Set, Array, String, Number, Math, RegExp, TypeError, Event, EventTarget, Symbol, expose, extend, error, need, dictionary, sequence } = T;
const { document, getComputedStyle, MutationObserver, StaticRange, InputEvent, DataTransfer, ClipboardEvent, CSS, Intl, DOMRect, DOMParser, TextDecoder } = global;
const HTML = 'http://www.w3.org/1999/xhtml';

// ---- trees ---------------------------------------------------------------

const isEl = (n) => n?.nodeType === 1, isText = (n) => n?.nodeType === 3;
const tag = (n, ...names) => isEl(n) && n.namespaceURI === HTML && names.includes(n.localName);
const lengthOf = (n) => n.nodeType === 10 ? 0 : n.data !== undefined && !isEl(n) ? n.length : n.childNodes.length;
const indexOf = (n) => { let i = 0; while (n = n.previousSibling) i++; return i; };
const has = (a, b) => a !== b && a.contains(b);
/** The node after another in tree order; `out` leaves out what is in it. */
function next(n, out = false) {
  if (!out && n.firstChild) return n.firstChild;
  while (n && !n.nextSibling) n = n.parentNode;
  return n && n.nextSibling;
}
function before(n) {
  if (!n.previousSibling) return n.parentNode;
  n = n.previousSibling;
  while (n.lastChild) n = n.lastChild;
  return n;
}
const ups = function* (n) { for (; n; n = n.parentNode) yield n; };
const up = (n, test) => { for (const a of ups(n)) if (test(a)) return a; return null; };
const downs = (n) => { const l = [], end = next(n, true); for (let c = next(n); c && c !== end; c = next(c)) l.push(c); return l; };
/** Whether a place is before (-1), at (0) or after (1) another. */
function order(a, i, b, j) {
  if (a === b) return i < j ? -1 : i > j ? 1 : 0;
  if (has(b, a)) { let c = a; while (c.parentNode !== b) c = c.parentNode; return indexOf(c) < j ? -1 : 1; }
  if (has(a, b)) return -order(b, j, a, i);
  return a.compareDocumentPosition(b) & 4 ? -1 : 1;
}

// ---- what can be edited --------------------------------------------------

// `driven` has what tells an EditContext of its element and of keys.
const everywhere = N.shared(), contexts = everywhere.editContexts ??= new WeakMap(), driven = everywhere.editDriven ??= new WeakMap();
const contextOf = (e) => contexts.get(e) ?? null;
/** Whether an element says that it is edited, that it is not, or nothing. */
function says(e) {
  if (contexts.has(e)) return true;
  if (e.namespaceURI !== HTML) return null;
  const v = e.getAttribute('contenteditable');
  return v === null ? null : /^(|true|plaintext-only)$/i.test(v) ? true : /^false$/i.test(v) ? false : null;
}
/** The element that is edited as a whole and that has this node in it. */
function hostOf(n) {
  let host = null, top = null;
  for (let e = isEl(n) ? n : n?.parentNode; isEl(e); e = e.parentNode) {
    const v = says(e);
    if (v === false) return host;
    if (v) host = e;
    top = e;
  }
  return top && N.design() && top === document.documentElement ? top : host;
}
const isHost = (n) => isEl(n) && hostOf(n) === n;
function canEdit(n) {
  const h = n && hostOf(n);
  return !!h && h !== n && (isEl(n) ? n.namespaceURI === HTML || n.localName === 'svg' || n.localName === 'math' : isEl(n.parentNode) && n.parentNode.namespaceURI === HTML);
}
const within = (n) => canEdit(n) || isHost(n);
const together = (a, b) => { const h = within(a) && hostOf(a); return !!h && within(b) && hostOf(b) === h; };
const isPlain = (host) => host.getAttribute('contenteditable')?.toLowerCase() === 'plaintext-only';

// ---- what is seen --------------------------------------------------------

const styleOf = (e, p) => getComputedStyle(e).getPropertyValue(p);
const display = (e) => styleOf(e, 'display');
const PARAGRAPHS = 'address article aside blockquote caption center col colgroup dd details dir div dl dt fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 header hgroup hr li listing menu nav ol p plaintext pre section summary table tbody td tfoot th thead tr ul xmp'.split(' ');
const isBlock = (n) => {
  if (!isEl(n)) return n?.nodeType === 9 || n?.nodeType === 11;
  const d = display(n);
  return d === '' ? tag(n, ...PARAGRAPHS) : !/^(inline|none|contents|ruby)/.test(d);
};
const isInline = (n) => n != null && !isBlock(n);
/** Things that are there although nothing is in them. */
const THINGS = /^(img|video|audio|canvas|iframe|object|embed|input|select|textarea|button|meter|progress|svg|math)$/;
const isThing = (n) => isEl(n) && THINGS.test(n.localName);
const isSpace = (t) => { // Whitespace that may collapse.
  if (!isText(t)) return false;
  if (t.data === '') return true;
  if (/[^\t\n\r ]/.test(t.data) || !isEl(t.parentNode)) return false;
  const w = styleOf(t.parentNode, 'white-space');
  return w === 'normal' || w === 'nowrap' || w === 'pre-line' && !t.data.includes('\n');
};
const keepsSpaces = (t) => /^(pre|pre-wrap|break-spaces)$/.test(isEl(t.parentNode) ? styleOf(t.parentNode, 'white-space') : '');
const isHidden = (n) => up(n, (a) => isEl(a) && display(a) === 'none') !== null;
function isLostSpace(t) {
  if (!isSpace(t)) return false;
  if (t.data === '' || !t.parentNode || isHidden(t.parentNode)) return true;
  let a = t.parentNode;
  while (!isBlock(a) && a.parentNode) a = a.parentNode;
  for (const go of [before, next]) {
    let r = t;
    while (r && has(a, r)) {
      r = go(r);
      if (!r || isBlock(r) || tag(r, 'br')) return true;
      if (isText(r) && !isSpace(r) || isThing(r)) break;
    }
  }
  return false;
}
/** What is next to a node on its line: `edge` of a block, `br` or `thing`. */
function beside(n, back) {
  const step = back ? 'previousSibling' : 'nextSibling', kid = back ? 'lastChild' : 'firstChild';
  for (let cur = n, down = false; ;) {
    let to = down ? cur[kid] : null;
    while (!to && !(to = cur[step])) {
      cur = cur.parentNode;
      if (!cur || isBlock(cur) || /^inline-/.test(display(cur))) return 'edge';
    }
    cur = to; down = false;
    if (isText(cur)) { if (!isSpace(cur)) return 'thing'; } else if (isEl(cur)) {
      const d = display(cur);
      if (d === 'none') continue;
      if (cur.localName === 'br') return 'br';
      if (isThing(cur) || /^inline-/.test(d)) return 'thing';
      if (isBlock(cur)) return 'edge';
      down = true;
    }
  }
}
/** A `<br>` that opens a line with nothing in it. */
const isLastBreak = (n) => tag(n, 'br') && beside(n, false) === 'edge';
/** A `<br>` that does nothing. */
const isExtraBreak = (n) => isLastBreak(n) && beside(n, true) === 'thing';
function shows(n) {
  if (isText(n)) return !isLostSpace(n);
  if (!isEl(n)) return n.nodeType === 9 || n.nodeType === 11;
  const d = display(n);
  if (d === 'none') return false;
  if (n.localName === 'br') return !isExtraBreak(n);
  return isThing(n) || isBlock(n) || [...n.childNodes].some(shows);
}
const isVisible = (n) => shows(n) && !(n.parentNode && isHidden(n.parentNode));
const isInvisible = (n) => n != null && !isVisible(n);
/** What only holds a line open. */
const isProp = (n) => tag(n, 'br') ? isLastBreak(n) && !isExtraBreak(n) : isEl(n) && isInline(n) && !isThing(n)
  && n.firstChild !== null && [...n.childNodes].every((c) => isProp(c) || isInvisible(c)) && [...n.childNodes].some(isProp);

// ---- the selection -------------------------------------------------------

const getSelection = global.getSelection.bind(global), selection = () => getSelection();
const active = () => { const s = selection(); return s?.rangeCount ? s.getRangeAt(0) : null; };
const collapse = (n, i) => selection().collapse(n, i);
const spanTo = (n, i, m, j) => { const s = selection(); s.collapse(n, i); s.extend(m, j); };
const collapseTo = (end) => { const s = selection(); if (s.rangeCount) end ? s.collapseToEnd() : s.collapseToStart(); };
const newRange = (n, i, m, j) => { const r = document.createRange(); r.setStart(n, i); r.setEnd(m, j); return r; };
/** Ranges that move along with what is moved. */
const tracked = [];
/** Moves a node, with the ends of ranges that are in it or next to it. */
function move(n, parent, ref = null) {
  if (ref === n) ref = n.nextSibling;
  const old = n.parentNode, was = old ? indexOf(n) : -1;
  const kept = [active(), ...tracked].filter((r) => r).map((r) => [r, r.startContainer, r.startOffset, r.endContainer, r.endOffset]);
  parent.insertBefore(n, ref);
  if (!kept.length) return;
  const now = indexOf(n);
  const fix = (m, i) => {
    if (n.contains(m)) return [m, i];
    if (m === old && (i === was || i === was + 1)) return [parent, now + i - was];
    if (m === old && i > was + 1) i--;
    if (m === parent && i > now) i++;
    return [m, i];
  };
  for (const [r, a, i, b, j] of kept) {
    const s = fix(a, i), e = fix(b, j);
    if (r.startContainer === s[0] && r.startOffset === s[1] && r.endContainer === e[0] && r.endOffset === e[1]) continue;
    r.setStart(...s); r.setEnd(...e);
  }
}
/** Nodes that are wholly in a range, in tree order. */
function contained(r, test = () => true) {
  const { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = r, out = [];
  let n = isEl(a) || a.nodeType === 9 || a.nodeType === 11 ? a.childNodes[i] ?? next(a, true) : next(a, true);
  const end = isEl(b) || b.nodeType === 9 || b.nodeType === 11 ? b.childNodes[j] ?? next(b, true) : b;
  if (a === b && !isEl(a) || order(a, i, b, j) >= 0) return out;
  for (; n && n !== end; n = next(n)) if (!n.contains(b) && test(n)) out.push(n);
  return out;
}
/** The same, but without what is in others of them. */
const outermost = (r, test) => { let last = null; return contained(r, (n) => !(last && has(last, n)) && test(n) && (last = n, true)); };
/** Nodes whose text is wholly or in part in a range. */
function touched(r, test = () => true) {
  if (!r || r.collapsed) return [];
  const { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = r, set = new Set(contained(r));
  if (isText(a) && i !== a.length) set.add(a);
  if (isText(b) && j !== 0) set.add(b);
  let top = null;
  for (const from of [a, b, a, b]) {
    for (const n of ups(from)) {
      if (set.has(n) || !n.firstChild) continue;
      let all = true;
      for (let c = n.firstChild; c && all; c = c.nextSibling) all = set.has(c);
      if (!all) { if (n !== from) break; continue; }
      if (has(n, a) && isText(a) && i !== 0 || has(n, b) && isText(b) && j !== b.length) break;
      set.add(n);
    }
  }
  const out = [...set];
  if (out.length > 1) { for (const n of out) if (!top || order(n, 0, top, 0) < 0) top = n; const l = []; for (let n = top; n && l.length < out.length; n = next(n)) if (set.has(n)) l.push(n); return l.filter(test); }
  return out.filter(test);
}
const isFormattable = (n) => (isText(n) || tag(n, 'img', 'br')) && canEdit(n) && isVisible(n);
const formattable = () => touched(active(), isFormattable);

// ---- changing trees ------------------------------------------------------

const make = (name) => document.createElement(name);
const insertAfter = (n, m) => m.parentNode.insertBefore(n, m.nextSibling);
/** Puts what is in an element in its place. */
function unwrap(e) { const l = [...e.childNodes]; for (const c of l) move(c, e.parentNode, e); e.remove(); return l; }
function rename(e, name) {
  if (tag(e, name) || !e.parentNode) return e;
  const n = make(name);
  e.parentNode.insertBefore(n, e);
  for (const a of e.attributes) n.setAttributeNS(a.namespaceURI, a.name, a.value);
  while (e.firstChild) move(e.firstChild, n);
  e.remove();
  return n;
}
function dropBreakBefore(n) {
  let r = n.previousSibling;
  if (!r) return;
  while (r.lastChild) r = r.lastChild;
  while (isInvisible(r) && !isExtraBreak(r) && r !== n.parentNode) r = before(r);
  if (isExtraBreak(r) && canEdit(r)) r.remove();
}
function dropBreakAtEnd(n) {
  let r = n;
  while (r.lastChild) r = r.lastChild;
  while (isInvisible(r) && !isExtraBreak(r) && r !== n) r = before(r);
  if (!isExtraBreak(r) || !canEdit(r)) return;
  while (canEdit(r.parentNode) && isInvisible(r.parentNode)) r = r.parentNode;
  r.remove();
}
const dropBreaks = (n) => { dropBreakBefore(n); dropBreakAtEnd(n); };

const NO = () => false, NOTHING = () => null;
/** Puts siblings into one element: one that is next to them, or a new one. */
function wrap(list, fits = NO, create = NOTHING) {
  if (!list.length || list.every((n) => isInvisible(n) && !tag(n, 'br')) || !list[0].parentNode) return null;
  const last = () => list.at(-1), show = (l, end) => { l = [...l]; return (end ? l.reverse() : l).find(isVisible); };
  if (isInline(last()) && !tag(last(), 'br') && tag(last().nextSibling, 'br')) list.push(last().nextSibling);
  while (isInvisible(list[0].previousSibling)) list.unshift(list[0].previousSibling);
  while (isInvisible(last().nextSibling)) list.push(last().nextSibling);
  const a = list[0].previousSibling, b = last().nextSibling;
  const to = a && canEdit(a) && fits(a) ? a : b && canEdit(b) && fits(b) ? b : create();
  if (!to) return null;
  if (!to.parentNode) {
    const p = list[0].parentNode, i = indexOf(list[0]);
    const rs = [active(), ...tracked].filter((r) => r).map((r) => [r, r.startContainer === p && r.startOffset === i, r.endContainer === p && r.endOffset === i]);
    p.insertBefore(to, list[0]);
    for (const [r, s, e] of rs) { if (e) r.setEnd(p, i + 1); if (s) r.setStart(p, i + 1); }
  }
  const from = list[0].parentNode;
  if (order(to, 0, list[0], 0) < 0) {
    if (isBlock(to) && isInline(show(to.childNodes, true)) && isInline(show(list)) && !tag(to.lastChild, 'br')) to.append(make('br'));
    for (const n of list) move(n, to);
  } else {
    if (isBlock(to) && isInline(show(to.childNodes)) && isInline(show(list, true)) && !tag(last(), 'br')) to.prepend(make('br'));
    for (const n of [...list].reverse()) move(n, to, to.firstChild);
  }
  if (canEdit(from) && !from.firstChild) from.remove();
  const after = to.nextSibling;
  if (after && canEdit(after) && fits(after)) {
    if (isBlock(to) && isInline(to.lastChild) && isInline(after.firstChild) && !tag(to.lastChild, 'br')) to.append(make('br'));
    while (after.firstChild) move(after.firstChild, to);
    after.remove();
  }
  dropBreaks(to);
  return to;
}

const HEADINGS = ['h1', 'h2', 'h3', 'h4', 'h5', 'h6'], TABLE = ['colgroup', 'table', 'tbody', 'tfoot', 'thead', 'tr'];
const INLINE = 'a abbr b bdi bdo cite code dfn em h1 h2 h3 h4 h5 h6 i kbd mark p pre q rp rt ruby s samp small span strong sub sup u var acronym listing strike xmp big blink font marquee nobr tt'.split(' ');
const CHILDREN = { __proto__: null, colgroup: ['col'], table: ['caption', 'col', 'colgroup', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr'], tbody: ['td', 'th', 'tr'], tr: ['td', 'th'], dl: ['dt', 'dd'], ol: ['dir', 'li', 'ol', 'ul'], hgroup: HEADINGS };
CHILDREN.tfoot = CHILDREN.thead = CHILDREN.tbody; CHILDREN.ul = CHILDREN.dir = CHILDREN.ol;
const LOOSE = ['body', 'caption', 'col', 'colgroup', 'frame', 'frameset', 'head', 'html', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr'];
const htmlName = (n) => isEl(n) && n.namespaceURI === HTML ? n.localName : null;
/** Whether a node, or an element with a name, may be in another. */
function mayHold(parent, child) {
  const named = typeof parent === 'string' ? parent : htmlName(parent);
  if (TABLE.includes(named) && isText(child) && /[^\t\n\f\r ]/.test(child.data)) return false;
  if (['script', 'style', 'plaintext', 'xmp'].includes(named) && !isText(child)) return false;
  if ([9, 10, 11].includes(child.nodeType)) return false;
  if (typeof child !== 'string') { child = htmlName(child); if (child === null) return true; }
  if (typeof parent !== 'string') {
    if (named === null) return parent.nodeType === 1 || parent.nodeType === 11;
    const inside = (names) => up(parent, (a) => names.includes(htmlName(a))) !== null;
    if (child === 'a' && inside(['a']) || PARAGRAPHS.includes(child) && inside(INLINE) || HEADINGS.includes(child) && inside(HEADINGS)) return false;
    parent = named;
  }
  if (CHILDREN[parent]) return CHILDREN[parent].includes(child);
  if (LOOSE.includes(child)) return false;
  if (child === 'dd' || child === 'dt') return false;
  if (child === 'li') return false;
  return !(parent === 'a' && child === 'a' || HEADINGS.includes(parent) && HEADINGS.includes(child) || parent === 'nobr' && child === 'nobr'
    || INLINE.includes(parent) && PARAGRAPHS.includes(child));
}

// ---- lines and blocks ----------------------------------------------------

const seenBlock = (n) => n && (isBlock(n) || tag(n, 'br')) && isVisible(n);
const startsBlock = (n, i) => !n.parentNode && i === 0 || i > 0 && !!seenBlock(n.childNodes[i - 1]);
const endsBlock = (n, i) => !n.parentNode && i === lengthOf(n) || n.childNodes[i] !== undefined && isBlock(n.childNodes[i]) && isVisible(n.childNodes[i]);
const atBlockEdge = (n, i) => startsBlock(n, i) || endsBlock(n, i);
function followsBreak(n) {
  let i = 0;
  while (!atBlockEdge(n, i)) {
    const c = n.childNodes[i - 1];
    if (c && isVisible(c)) return false;
    if (i === 0 || !n.firstChild) { i = indexOf(n); n = n.parentNode; } else { n = c; i = lengthOf(n); }
  }
  return true;
}
function precedesBreak(n) {
  let i = lengthOf(n);
  while (!atBlockEdge(n, i)) {
    const c = n.childNodes[i];
    if (c && isVisible(c)) return false;
    if (i === lengthOf(n) || !n.firstChild) { i = 1 + indexOf(n); n = n.parentNode; } else { n = c; i = 0; }
  }
  return true;
}
/** A range that takes in whole blocks. */
function blocksOf(r) {
  let { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = r;
  const item = (n) => [...ups(n)].filter((x) => tag(x, 'li')).at(-1);
  const li = item(a), lj = item(b);
  if (li) { i = indexOf(li); a = li.parentNode; }
  if (!startsBlock(a, i)) do { if (i === 0) { i = indexOf(a); a = a.parentNode; } else i--; } while (!atBlockEdge(a, i));
  while (i === 0 && a.parentNode) { i = indexOf(a); a = a.parentNode; }
  if (lj) { j = 1 + indexOf(lj); b = lj.parentNode; }
  if (!endsBlock(b, j)) do { if (j === lengthOf(b)) { j = 1 + indexOf(b); b = b.parentNode; } else j++; } while (!atBlockEdge(b, j));
  while (j === lengthOf(b) && b.parentNode) { j = 1 + indexOf(b); b = b.parentNode; }
  return newRange(a, i, b, j);
}
const nextPoint = (n, i) => {
  if (lengthOf(n) === 0) return null;
  if (i === lengthOf(n) && n.parentNode && isInline(n)) return [n.parentNode, 1 + indexOf(n)];
  const c = n.childNodes[i];
  return c && lengthOf(c) !== 0 && isInline(c) ? [c, 0] : null;
};
const lastPoint = (n, i) => {
  if (lengthOf(n) === 0) return null;
  if (i === 0 && n.parentNode && isInline(n)) return [n.parentNode, indexOf(n)];
  const c = n.childNodes[i - 1];
  return c && lengthOf(c) !== 0 && isInline(c) ? [c, lengthOf(c)] : null;
};
const farthest = (step, p) => { for (let q; q = step(...p);) p = q; return p; };

/** Takes siblings out of the element that they are in. */
function split(list) {
  const from = list[0]?.parentNode;
  if (!from || !canEdit(from) || !from.parentNode) return;
  const first = list.includes(from.firstChild), last = () => list.at(-1);
  if (first) dropBreakBefore(from);
  const follows = first && followsBreak(from), precedes = list.includes(from.lastChild) && precedesBreak(from);
  if (!first && list.includes(from.lastChild)) {
    for (const n of [...list].reverse()) move(n, from.parentNode, from.nextSibling);
    if (precedes && !precedesBreak(last())) insertAfter(make('br'), last());
    dropBreakAtEnd(from);
    return;
  }
  if (!first) {
    const copy = from.cloneNode(false);
    from.removeAttribute('id');
    from.parentNode.insertBefore(copy, from);
    while (list[0].previousSibling) move(from.firstChild, copy);
  }
  for (const n of list) move(n, from.parentNode, from);
  if (follows && !followsBreak(list[0])) list[0].before(make('br'));
  if (isInline(last()) && !tag(last(), 'br') && tag(from.firstChild, 'br') && isBlock(from)) from.firstChild.remove();
  if (!from.firstChild) {
    from.remove();
    if (precedes && !precedesBreak(last())) insertAfter(make('br'), last());
  } else dropBreakBefore(from);
  if (!last().nextSibling && last().parentNode) dropBreakAtEnd(last().parentNode);
}
const takeOut = (n) => { if (n.firstChild) split([...n.childNodes]); else n.remove(); };
const allowedAbove = (n) => { for (let a = n.parentNode; a && together(a, n); a = a.parentNode) if (mayHold(a, n)) return true; return false; };
/** Takes a node out of what may not have it. */
function fixAbove(n) {
  if (!canEdit(n)) return;
  if (!allowedAbove(n)) {
    if (tag(n, 'dd', 'dt')) { wrap([n], (e) => tag(e, 'dl') && !e.attributes.length, () => make('dl')); return; }
    if (!mayHold(hostOf(n), 'p') || !tag(n, ...PARAGRAPHS)) return;
    n = rename(n, separator);
    fixAbove(n);
    for (const c of [...n.childNodes]) if (tag(c, ...PARAGRAPHS)) { const v = record([c]); split([c]); restore(v); }
    return;
  }
  const v = record([n]);
  while (n.parentNode && !mayHold(n.parentNode, n)) { const p = n.parentNode; split([n]); if (n.parentNode === p) break; }
  restore(v);
}

// ---- the look of text ----------------------------------------------------

let withCss = false, separator = 'div';
const PROPERTY = { __proto__: null, backcolor: 'background-color', bold: 'font-weight', fontname: 'font-family', fontsize: 'font-size', forecolor: 'color', hilitecolor: 'background-color', italic: 'font-style' };
const ON = { __proto__: null, bold: ['bold', '600', '700', '800', '900'], italic: ['italic', 'oblique'], strikethrough: ['line-through'], subscript: ['subscript'], superscript: ['superscript'], underline: ['underline'] };
const LINES = { __proto__: null, strikethrough: 'line-through', underline: 'underline' };
const SIZES = ['x-small', 'small', 'medium', 'large', 'x-large', 'xx-large', 'xxx-large'], PIXELS = [10, 13, 16, 18, 24, 32, 48];
const isColor = (c) => c === 'backcolor' || c === 'hilitecolor' || c === 'forecolor';
const isLink = (c) => c === 'createlink' || c === 'unlink';
let brush;
const plainColors = new Map();
/** A colour the way a canvas writes it, or null. */
function plain(v) {
  if (plainColors.has(v)) return plainColors.get(v);
  let r = null;
  if (CSS.supports('color', v) && !/^\s*(inherit|initial|unset|revert|revert-layer|currentcolor)\s*$/i.test(v)) {
    brush ??= new T.OffscreenCanvas(1, 1).getContext('2d');
    brush.fillStyle = '#000'; brush.fillStyle = v; r = brush.fillStyle;
  }
  if (plainColors.size > 500) plainColors.clear();
  plainColors.set(v, r);
  return r;
}
/** Whether two values of a command are the same thing. */
function same(c, a, b) {
  if (a === b) return true;
  if (a === null || b === null) return false;
  if (isColor(c)) return plain(a) === plain(b);
  const w = (v) => v === 'bold' ? '700' : v === 'normal' ? '400' : v;
  return c === 'bold' && w(a) === w(b);
}
const pixels = (v) => { const i = SIZES.indexOf(v); return i < 0 ? v : `${PIXELS[i]}px`; };
const alike = (c, a, b) => same(c, a, b) || c === 'fontsize' && a !== null && b !== null && SIZES.includes(a) !== SIZES.includes(b) && pixels(a) === pixels(b);
/** What a command has done to a node as far as can be seen. */
function look(n, c) {
  if (!isEl(n)) { n = n.parentNode; if (!isEl(n)) return null; }
  if (isLink(c)) return up(n, (a) => tag(a, 'a') && a.hasAttribute('href'))?.getAttribute('href') ?? null;
  if (c === 'backcolor' || c === 'hilitecolor') {
    let v = styleOf(n, 'background-color');
    while (/^(transparent|rgba\(.*, 0\)|.*\/ 0\))$/.test(v) && isEl(n.parentNode)) { n = n.parentNode; v = styleOf(n, 'background-color'); }
    return v;
  }
  if (c === 'subscript' || c === 'superscript') {
    let sub = false, sup = false;
    for (; isInline(n); n = n.parentNode) if (tag(n, 'sub')) sub = true; else if (tag(n, 'sup')) sup = true;
    return sub && sup ? 'mixed' : sub ? 'subscript' : sup ? 'superscript' : null;
  }
  if (LINES[c]) return up(n, (a) => isEl(a) && styleOf(a, 'text-decoration-line').includes(LINES[c])) ? LINES[c] : null;
  return styleOf(n, PROPERTY[c]);
}
/** What an element itself says for a command. */
function own(e, c) {
  if ((c === 'backcolor' || c === 'hilitecolor') && display(e) !== 'inline') return null;
  if (isLink(c)) return tag(e, 'a') ? e.getAttribute('href') : null;
  if (c === 'subscript' || c === 'superscript') return tag(e, 'sup') ? 'superscript' : tag(e, 'sub') ? 'subscript' : null;
  const styled = e.hasAttribute('style');
  if (LINES[c]) {
    const v = styled ? e.style.getPropertyValue('text-decoration-line') : '';
    if (v) return v.includes(LINES[c]) ? LINES[c] : null;
    return (c === 'underline' ? tag(e, 'u') : tag(e, 's', 'strike')) ? LINES[c] : null;
  }
  const p = PROPERTY[c], v = styled ? e.style.getPropertyValue(p) : '';
  if (v) return v;
  if (tag(e, 'font')) {
    if (c === 'forecolor' && e.hasAttribute('color')) return styleOf(e, 'color');
    if (c === 'fontname' && e.hasAttribute('face')) return e.getAttribute('face');
    const m = c === 'fontsize' && /^\s*([+-]?)(\d+)/.exec(e.getAttribute('size') ?? '');
    if (m) return SIZES[Math.min(7, Math.max(1, m[1] ? 3 + Number(m[1] + m[2]) : Number(m[2]))) - 1];
  }
  if (c === 'bold' && tag(e, 'b', 'strong')) return 'bold';
  if (c === 'italic' && tag(e, 'i', 'em')) return 'italic';
  return null;
}
const MARKS = ['a', 'b', 'em', 'font', 'i', 's', 'span', 'strike', 'strong', 'sub', 'sup', 'u'];
const ownAttributes = (e, names) => e.getAttributeNames().every((a) => names.includes(a));
const isMark = (e) => tag(e, 'b', 'em', 'i', 's', 'span', 'strike', 'strong', 'sub', 'sup', 'u') && ownAttributes(e, ['style'])
  || tag(e, 'font') && ownAttributes(e, ['style', 'color', 'face', 'size']) || tag(e, 'a') && ownAttributes(e, ['style', 'href']);
/** What a `style` attribute sets, by name, as it is written. */
const written = (e) => (e.getAttribute('style') ?? '').replace(/\/\*.*?\*\//gs, '').split(/;(?![^(]*\))/).map((d) => /^\s*([^:]*?)\s*:\s*([^]*?)\s*$/.exec(d)).filter((m) => m).map((m) => [m[1].toLowerCase(), m[2]]);
/** An element that does only one thing. */
function isSimple(e) {
  if (!tag(e, ...MARKS)) return false;
  const names = e.getAttributeNames();
  if (!names.length) return true;
  if (names.length > 1) return false;
  if (names[0] === 'href') return tag(e, 'a');
  if (names[0] !== 'style') return tag(e, 'font') && ['color', 'face', 'size'].includes(names[0]);
  const set = written(e);
  if (!set.length) return true;
  if (set.length > 1) return false;
  const [k, v] = set[0], line = k === 'text-decoration' || k === 'text-decoration-line';
  return tag(e, 'b', 'strong') && k === 'font-weight' || tag(e, 'i', 'em') && k === 'font-style' || tag(e, 'a', 'font', 'span') && !line
    || line && tag(e, 'a', 'font', 's', 'span', 'strike', 'u') && /^(line-through|underline|overline|none)$/.test(v);
}
const tidyStyle = (e) => { if (e.getAttribute('style') === '') e.removeAttribute('style'); };
/** Has an element say nothing for a command. Returns what was in it. */
function clear(e, c) {
  if (!canEdit(e) || own(e, c) === null) return [];
  if (isSimple(e)) return unwrap(e);
  if (LINES[c]) {
    const v = e.style.getPropertyValue('text-decoration-line');
    if (v.includes(LINES[c])) { const rest = v.replace(LINES[c], '').trim(); e.style.setProperty('text-decoration', ''); if (rest) e.style.setProperty('text-decoration', rest); tidyStyle(e); }
  }
  if (PROPERTY[c]) { e.style.removeProperty(PROPERTY[c]); tidyStyle(e); }
  if (tag(e, 'font')) { const a = { forecolor: 'color', fontname: 'face', fontsize: 'size' }[c]; if (a) e.removeAttribute(a); }
  if (tag(e, 'a') && isLink(c)) e.removeAttribute('href');
  return own(e, c) === null ? [] : [rename(e, 'span')];
}
function pushDown(n, c, v) {
  if (!isEl(n.parentNode) || alike(c, look(n, c), v)) return;
  const list = [];
  for (let a = n.parentNode; isEl(a) && canEdit(a) && !alike(c, look(a, c), v); a = a.parentNode) list.push(a);
  if (!list.length) return;
  let said = own(list.at(-1), c);
  if (said === null && v !== null) return;
  if (v !== null && !alike(c, look(list.at(-1).parentNode, c), v)) return;
  while (list.length) {
    const a = list.pop();
    said = own(a, c) ?? said;
    const kids = [...a.childNodes];
    if (own(a, c) !== null) clear(a, c);
    for (const k of kids) {
      if (k === n || k === list.at(-1)) continue;
      const o = isEl(k) ? own(k, c) : null;
      if (o === null || same(c, o, said)) force(k, c, said);
    }
  }
}
function reorder(n, c, v) {
  let e = n;
  while (isMark(e) && e.childNodes.length === 1 && isMark(e.firstChild) && (!isSimple(e) || !same(c, own(e, c), v))) e = e.firstChild;
  if (e === n || !isSimple(e) || !same(c, own(e, c), v) || !alike(c, look(e, c), v)) return;
  while (e.firstChild) move(e.firstChild, e.parentNode, e);
  n.parentNode.insertBefore(e, n.nextSibling);
  move(n, e);
}
/** Has a node look as a command says. */
function force(n, c, v) {
  if (!n.parentNode || v === null) return;
  const inside = () => { for (const k of [...n.childNodes]) { const o = isEl(k) ? own(k, c) : null; if (o === null || same(c, o, v)) force(k, c, v); } };
  const fits = mayHold('span', n);
  if (fits) {
    if (n.previousSibling) reorder(n.previousSibling, c, v);
    if (n.nextSibling) reorder(n.nextSibling, c, v);
    wrap([n], (e) => isSimple(e) && (c !== 'bold' || !tag(e, 'strong') && (e.localName === 'span') === withCss) && same(c, own(e, c), v) && alike(c, look(e, c), v));
  }
  if (isInvisible(n) || alike(c, look(n, c), v)) return;
  if (!fits) { inside(); return; }
  let e = null;
  if (!withCss) {
    if (c === 'bold' && v === 'bold') e = make('b');
    else if (c === 'italic' && v === 'italic') e = make('i');
    else if (c === 'strikethrough' && v === 'line-through') e = make('strike');
    else if (c === 'underline' && v === 'underline') e = make('u');
    else if (c === 'forecolor' && /^#/.test(plain(v) ?? '')) { e = make('font'); e.setAttribute('color', plain(v)); }
    else if (c === 'fontname') { e = make('font'); e.setAttribute('face', v); }
  }
  if (isLink(c)) {
    e = make('a'); e.setAttribute('href', v);
    for (let a = n.parentNode; a; a = a.parentNode) if (tag(a, 'a')) a = rename(a, 'span');
  }
  if (c === 'fontsize' && SIZES.includes(v) && (!withCss || v === 'xxx-large')) { e = make('font'); e.setAttribute('size', SIZES.indexOf(v) + 1); }
  if (c === 'subscript' || c === 'superscript') e = v === 'subscript' ? make('sub') : v === 'superscript' ? make('sup') : e;
  e ??= make('span');
  n.parentNode.insertBefore(e, n);
  if (PROPERTY[c] && !alike(c, look(e, c), v)) e.style.setProperty(PROPERTY[c], v);
  if (LINES[c] && v === LINES[c] && look(e, c) !== v) e.style.setProperty('text-decoration', v);
  move(n, e);
  if (isEl(n) && !alike(c, look(n, c), v)) { move(n, e.parentNode, e); e.remove(); inside(); }
}
const RECORDED = ['subscript', 'bold', 'fontname', 'fontsize', 'forecolor', 'hilitecolor', 'italic', 'strikethrough', 'underline'];
const teller = (n, c) => up(isEl(n) ? n : n.parentNode, (a) => !isEl(a) || own(a, c) !== null);
const record = (list) => list.flatMap((n) => RECORDED.map((c) => { const a = teller(n, c); return [n, c, isEl(a) ? own(a, c) : null]; }));
function restore(values) {
  for (const [n, c, v] of values) {
    const a = teller(n, c), e = isEl(a);
    if (v === null && e) pushDown(n, c, null);
    else if (e ? !same(c, own(a, c), v) : v !== null) force(n, c, v);
  }
}

// ---- what the next text will look like -----------------------------------

const states = new Map(), values = new Map();
let known = null;
const place = () => { const r = active(); return r ? [r.startContainer, r.startOffset, r.endContainer, r.endOffset] : []; };
/** What was asked for is forgotten once the selection is elsewhere. */
function fresh() {
  if (!states.size && !values.size) return;
  const now = place();
  if (now.length !== known.length || now.some((v, i) => v !== known[i])) { states.clear(); values.clear(); }
}
const valueKey = (c) => c === 'backcolor' ? 'hilitecolor' : c;
const stateSet = (c) => { fresh(); return states.get(c); };
const valueSet = (c) => { fresh(); return values.get(valueKey(c)); };
const setState = (c, v) => { fresh(); known = place(); if (v === undefined) states.delete(c); else states.set(c, v); };
const setValue = (c, v) => { fresh(); known = place(); if (v === undefined || v === null) values.delete(valueKey(c)); else values.set(valueKey(c), v); };
const TOGGLES = ['bold', 'italic', 'strikethrough', 'subscript', 'superscript', 'underline'];
function overrides() {
  const l = [];
  if (valueSet('createlink') !== undefined) l.push(['createlink', valueSet('createlink')]);
  for (const c of TOGGLES) if (stateSet(c) !== undefined) l.push([c, stateSet(c)]);
  for (const c of ['fontname', 'fontsize', 'forecolor', 'hilitecolor']) if (valueSet(c) !== undefined) l.push([c, valueSet(c)]);
  return l;
}
function looks() {
  const n = formattable()[0];
  if (!n) return [];
  return [['createlink', look(n, 'createlink')], ...TOGGLES.map((c) => [c, ON[c].includes(look(n, c))]), ...['fontname', 'forecolor', 'hilitecolor'].map((c) => [c, valueOf(c)]), ['fontsize', look(n, 'fontsize')]];
}
function restoreLooks(list) {
  let n = formattable()[0];
  if (!n) { for (const [c, v] of list) if (typeof v === 'boolean') setState(c, v); else if (v !== null) setValue(c, v); return; }
  for (const [c, v] of list) {
    if (typeof v === 'boolean') { if (stateOf(c) === v) continue; COMMANDS[c].act(''); } else if (v === null) continue;
    else if (c === 'createlink') { const o = valueSet(c); if (o !== undefined ? o === v : look(n, c) === v) continue; COMMANDS[c].act(v); } else if (c === 'fontsize') {
      const o = valueSet(c);
      if (o !== undefined ? o === v : alike(c, look(n, c), v)) continue;
      COMMANDS[c].act(legacySize(parseFloat(pixels(v))));
    } else { if (same(c, valueOf(c), v)) continue; COMMANDS[c].act(v); }
    n = formattable()[0] ?? n;
  }
}
const legacySize = (px) => { for (let i = 0; i < 6; i++) if (px < (PIXELS[i] + PIXELS[i + 1]) / 2) return `${i + 1}`; return '7'; };

/** Cuts text at the ends of the selection, so that whole nodes are in it. */
function splitEnds() {
  const r = active();
  let { startContainer: a, startOffset: i } = r;
  if (isText(a) && canEdit(a) && i !== 0 && i !== a.length) {
    const one = r.endContainer === a, j = r.endOffset, b = a.splitText(i);
    if (one) r.setEnd(b, j - i);
    r.setStart(b, 0);
  }
  const { endContainer: b, endOffset: j } = r;
  if (isText(b) && canEdit(b) && j !== 0 && j !== b.length) { b.splitText(j); if (r.endContainer !== b || r.endOffset !== j) r.setEnd(b, j); }
}
/** Has the selection look as a command says. */
function apply(c, v) {
  if (!formattable().length) {
    if (ON[c]) setState(c, ON[c].includes(v));
    if (c === 'subscript') setState('superscript', undefined);
    if (c === 'superscript') setState('subscript', undefined);
    if (v === null) setValue(c, null); else if (c === 'createlink' || !ON[c]) setValue(c, v);
    return;
  }
  splitEnds();
  for (const e of touched(active(), (n) => isEl(n) && canEdit(n))) clear(e, c);
  const all = active().commonAncestorContainer; // What everything is in is not what is meant.
  for (const n of touched(active(), (n) => canEdit(n) && !(isEl(n) && isInline(n) && n.contains(all)))) { pushDown(n, c, v); if (mayHold('span', n)) force(n, c, v); }
}

// ---- spaces --------------------------------------------------------------

const SPACE = ' ', FIXED = '\u00a0';
function spaces(n, start, end) {
  if (n === 0) return '';
  if (n === 1) return start || end ? FIXED : SPACE;
  let s = '';
  const pair = start ? FIXED + SPACE : SPACE + FIXED;
  while (n > 3) { s += pair; n -= 2; }
  if (n === 3) return s + (start ? end ? FIXED + SPACE + FIXED : FIXED + FIXED + SPACE : end ? SPACE + FIXED + FIXED : SPACE + FIXED + SPACE);
  return s + (start ? end ? FIXED + FIXED : FIXED + SPACE : end ? SPACE + FIXED : FIXED + SPACE);
}
const gives = (c) => c === SPACE || c === FIXED;
/** Has a run of spaces around a place show as many as there are. */
function fixSpaces(n, i, collapse = true) {
  if (!within(n)) return;
  let a = n, s = i;
  for (;;) {
    const c = a.childNodes[s - 1];
    if (c && together(c, a)) { a = c; s = lengthOf(c); } else if (s === 0 && a.parentNode && together(a, a.parentNode) && !followsBreak(a)) { s = indexOf(a); a = a.parentNode; } else if (isText(a) && s !== 0 && gives(a.data[s - 1]) && !keepsSpaces(a)) s--; else break;
  }
  let b = a, e = s, count = 0, lost = s === 0 && followsBreak(a);
  for (;;) {
    const c = b.childNodes[e];
    if (c && together(c, b)) { b = c; e = 0; } else if (e === lengthOf(b) && b.parentNode && together(b, b.parentNode) && !precedesBreak(b)) { e = 1 + indexOf(b); b = b.parentNode; } else if (isText(b) && e !== b.length && gives(b.data[e]) && !keepsSpaces(b)) {
      if (collapse && lost && b.data[e] === SPACE) { b.deleteData(e, 1); continue; }
      lost = b.data[e] === SPACE;
      e++; count++;
    } else break;
  }
  if (collapse) while (order(a, s, b, e) < 0) {
    const c = b.childNodes[e - 1];
    if (c && together(c, b)) { b = c; e = lengthOf(c); } else if (e === 0 && b.parentNode && together(b, b.parentNode)) { e = indexOf(b); b = b.parentNode; } else if (isText(b) && e === b.length && b.data[e - 1] === SPACE && !keepsSpaces(b) && precedesBreak(b)) { e--; count--; b.deleteData(e, 1); } else break;
  }
  if (!count) return;
  const text = spaces(count, s === 0 && followsBreak(a), e === lengthOf(b) && precedesBreak(b));
  for (let k = 0; order(a, s, b, e) < 0;) {
    const c = a.childNodes[s];
    if (c) { a = c; s = 0; } else if (!isText(a) || s === a.length) { s = 1 + indexOf(a); a = a.parentNode; } else {
      const w = text[k++];
      if (w !== undefined && w !== a.data[s]) { a.insertData(s, w); a.deleteData(s + 1, 1); }
      s++;
    }
  }
}

// ---- deleting ------------------------------------------------------------

/** What is next to a place: a `char`, a `thing` (as a whole), a `line` (the place in the neighbouring line) or `none`. */
function seek(n, i, back) {
  let crossed = false;
  const root = hostOf(n), at = (what, node, k) => ({ what, n: node, i: k, crossed });
  for (;;) {
    if (isText(n)) {
      if (back ? i > 0 : i < n.length) {
        if (!isLostSpace(n) && !isHidden(n.parentNode)) {
          const soft = !keepsSpaces(n), space = softOf(n);
          let k = i;
          if (soft) while (back ? k > 0 && space.test(n.data[k - 1]) : k < n.length && space.test(n.data[k])) k += back ? -1 : 1;
          if (back ? k > 0 : k < n.length) return crossed ? at('line', n, k) : at('char', n, k === i ? i : back ? k + 1 : k - 1);
          if (k !== i && !crossed && beside(n, back) === 'thing') return at('char', n, back ? k + 1 : k - 1);
        }
        i = back ? 0 : n.length;
      }
    } else {
      const c = n.childNodes[back ? i - 1 : i];
      if (c) {
        if (isEl(c) && display(c) === 'none' || !isEl(c) && !isText(c)) { i += back ? -1 : 1; continue; }
        if (tag(c, 'br')) {
          if (isExtraBreak(c)) { i += back ? -1 : 1; continue; }
          return crossed ? at('line', n, isLastBreak(c) || !back ? indexOf(c) : i) : at('thing', n, i);
        }
        if (isEl(c) && (isWhole(c) || !canEdit(c))) {
          if (tag(c, 'input') && c.type === 'hidden') { i += back ? -1 : 1; continue; }
          return crossed && !isBlock(c) ? at('line', n, i) : at('thing', n, i);
        }
        if (tag(c, 'table')) return at('table', n, i);
        if (isBlock(c) && !/^inline-/.test(display(c))) crossed = true;
        n = c; i = back ? lengthOf(c) : 0;
        continue;
      }
    }
    if (n === root || tag(n, 'td', 'th', 'caption')) return at('none', n, i);
    if (isBlock(n) && !/^inline-/.test(display(n))) crossed = true;
    i = indexOf(n) + (back ? 0 : 1); n = n.parentNode;
  }
}
const SOFT = /[\t\n\r ]/;
/** The white space of a text that may collapse. */
const softOf = (t) => isEl(t.parentNode) && styleOf(t.parentNode, 'white-space') === 'pre-line' ? /[\t\r ]/ : SOFT;
const endsRow = (s, back) => s.what === 'char' && s.n.data[back ? s.i - 1 : s.i] === '\n' && (keepsSpaces(s.n) || !softOf(s.n).test('\n'));
const atEdge = (n, i, back) => { const s = seek(n, i, back); return s.crossed || s.what === 'none' || s.what === 'table' || endsRow(s, back) || s.what === 'thing' && tag(s.n.childNodes[back ? s.i - 1 : s.i], 'br'); };
/** The box whose lines a place is in. */
const lineOf = (n) => up(n, (x) => isEl(x) && (isHost(x) || isBlock(x) && !/^inline-/.test(display(x)))) ?? n;
const cellOf = (n) => up(n, (x) => tag(x, 'td', 'th', 'caption'));
const isBare = (n) => ![...n.childNodes].some((c) => !isText(c) || c.length !== 0);
/** Goes from a place up into a box, cutting what is in between where it has to. */
function climb(n, i, box) {
  while (n !== box) {
    const p = n.parentNode, k = indexOf(n);
    if (i === 0) i = k;
    else {
      if (i !== lengthOf(n)) {
        if (isText(n)) n.splitText(i); else {
          const twin = n.cloneNode(false);
          twin.removeAttribute('id');
          while (n.childNodes[i]) twin.append(n.childNodes[i]);
          insertAfter(twin, n);
        }
      }
      i = k + 1;
    }
    n = p;
  }
  return i;
}
/** Takes away what is left empty, up to a box that stays. */
function prune(n, keep, blocks = false) {
  while (n && !isHost(n) && canEdit(n) && n !== keep && !tag(n, 'td', 'th', 'caption', 'tr', 'tbody', 'thead', 'tfoot') && !(keep && n.contains(keep)) && (isText(n) ? n.length === 0 : !isThing(n) && !tag(n, 'br') && isBare(n) && (blocks || isInline(n)))) {
    const p = n.parentNode;
    n.remove();
    n = p;
  }
}
const CARRIED = ['color', 'font-family', 'font-size', 'font-style', 'font-weight', 'background-color', 'text-decoration-line'];
/** What a box makes its text look like, as far as it is not as in another. */
function carried(from, to) {
  const l = new Map();
  for (let e = from; isEl(e) && !e.contains(to) && !isHost(e); e = e.parentNode) {
    for (const p of CARRIED) { const v = e.style.getPropertyValue(p); if (v && !l.has(p) && styleOf(e, p) !== styleOf(to, p)) l.set(p, v); }
  }
  return [...l];
}
/** Puts the caret at a place, in the text next to it if there is one. */
function caretAt(n, i, forward = atEdge(n, i, true)) {
  if (isEl(n)) {
    const side = (k) => {
      let c = n.childNodes[k];
      while (isEl(c) && canEdit(c) && isInline(c) && !isWhole(c)) c = forward ? c.firstChild : c.lastChild;
      return isText(c) && c.length !== 0 && canEdit(c) ? c : null;
    };
    const c = side(forward ? i : i - 1);
    if (c) { collapse(c, forward ? 0 : c.length); return; }
  }
  collapse(n, i);
}
/** Keeps the white space next to a place from vanishing. */
function saveSpaces(n, i) {
  if (!isText(n) || keepsSpaces(n)) return;
  if (i > 0 && n.data[i - 1] === ' ' && (i < n.length ? SOFT.test(n.data[i]) : atEdge(n, i, false))) n.replaceData(i - 1, 1, '\xa0');
  else if (i > 0 && i === n.length && n.data[i - 1] === ' ') {
    const s = seek(n, i, false);
    if (s.what === 'char' && SOFT.test(s.n.data[s.i])) s.n.replaceData(s.i, 1, '\xa0');
  }
  if (i < n.length && n.data[i] === ' ' && atEdge(n, i, true)) n.replaceData(i, 1, '\xa0');
}
/** Goes into what starts or ends at a place. */
function inside(n, i, end) {
  for (;;) {
    const c = n.childNodes?.[end ? i - 1 : i];
    if (!c || isEl(c) && (!canEdit(c) || isWhole(c)) || !isEl(c) && !isText(c)) return [n, i];
    n = c; i = end ? lengthOf(c) : 0;
  }
}
/** Whether nothing is in a box but what holds it open. */
const isHollow = (e) => ![...e.childNodes].some((c) => isVisible(c) && !isProp(c));
/** Makes the white space around the caret such that all of it is seen. */
function balance(n, i) {
  if (!isText(n) || keepsSpaces(n)) return;
  let a = i, b = i;
  while (a > 0 && /[ \xa0]/.test(n.data[a - 1])) a--;
  while (b < n.length && /[ \xa0]/.test(n.data[b])) b++;
  if (a === b) return;
  const first = atEdge(n, a, true), last = b === n.length;
  let t = '';
  for (let k = b - a; k--;) t = (t[0] === ' ' || !t && last || !k && first ? '\xa0' : ' ') + t;
  if (t !== n.data.slice(a, b)) n.replaceData(a, b - a, t);
}
function deleteSelection({ merge = true, backward = false, wide = true } = {}) {
  let r = active();
  if (!r) return;
  let [a, i] = [r.startContainer, r.startOffset], [b, j] = [r.endContainer, r.endOffset];
  const line = (n) => isInline(n) && isVisible(n), kids = (n) => n.childNodes ?? [];
  if (!(isBlock(kids(a)[i]) && line(kids(a)[i - 1]))) [a, i] = inside(a, i, false);
  if (isBlock(kids(b)[j - 1]) && line(kids(b)[j])); else if (j > 0 && isBlock(b.childNodes?.[j - 1]) && isBlock(b.childNodes[j]) && canEdit(b.childNodes[j]) && !tag(b.childNodes[j], 'table', 'hr', 'td', 'th', 'tr', 'tbody')) [b, j] = inside(b, j, false);
  else [b, j] = inside(b, j, true);
  if (order(a, i, b, j) >= 0) { collapseTo(backward); return false; }
  if (!isText(a) && tag(kids(a)[i - 1], 'br') && isLastBreak(kids(a)[i - 1]) && canEdit(kids(a)[i - 1]) && lineOf(a) !== lineOf(b)) i--;
  if (wide) for (let t = a; t = up(t, (x) => tag(x, 'table')); t = t.parentNode) {
    if (!t.contains(b) || !canEdit(t)) continue;
    const cells = [...t.querySelectorAll('td, th')];
    if (cells[0]?.contains(a) && cells.at(-1).contains(b) && !newRange(t, 0, a, i).toString().trim() && !newRange(b, j, t, lengthOf(t)).toString().trim()) {
      a = b = t.parentNode; i = indexOf(t); j = i + 1;
      break;
    }
  }
  const first = lineOf(a), last = lineOf(b), how = looks(), dress = isText(a) ? a.parentNode : a, starts = atEdge(a, i, true), fresh = first !== last && atEdge(b, j, true);
  if (a === b && isText(a) && canEdit(a)) a.deleteData(i, j - i);
  else {
    const list = outermost(newRange(a, i, b, j), (n) => (canEdit(n) || !!n.parentNode && within(n.parentNode)) && !tag(n, 'thead', 'tbody', 'tfoot', 'th', 'td'));
    const s = newRange(a, i, a, i), e = newRange(b, j, b, j);
    if (isText(b) && canEdit(b)) { b.deleteData(0, j); if (first === last && b.length === 0) prune(b, null); }
    if (isText(a) && canEdit(a)) a.deleteData(i, a.length - i);
    for (const n of list) { const p = n.parentNode; if (!p || n === first || n === last) { if (n.replaceChildren) n.replaceChildren(); continue; } n.remove(); if (p !== s.startContainer && p !== e.startContainer) prune(p, null); }
    ({ startContainer: a, startOffset: i } = s);
    ({ startContainer: b, startOffset: j } = e);
  }
  const s = newRange(a, i, a, i), cell = cellOf(last), done = () => { ({ startContainer: a, startOffset: i } = s); };
  const same = a === b;
  if (first !== last && b.isConnected && !same) {
    if (!merge || !together(first, last) || cell && !cell.contains(first)) {
      if (cell && !cell.contains(first) && noneSeen(cell)) cell.append(make('br'));
    } else if (starts && !last.contains(first) && (first.contains(last) || fresh && isHollow(first) && !tag(first, ...ITEMS))) {
      const e = newRange(b, j, b, j);
      prune(a, last, true);
      if (first.isConnected && !isHost(first) && noneSeen(first) && !first.contains(last)) { const p = first.parentNode; first.remove(); prune(p, last, true); }
      caretAt(e.startContainer, e.startOffset, true);
      s.setStart(active().startContainer, active().startOffset); s.collapse(true);
    } else {
      const from = climb(b, j, last), run = [], above = first.contains(last) ? [...ups(last)].find((x) => x.parentNode === first) : null, beyond = above?.nextSibling;
      for (let n = last.childNodes[from]; isInline(n); n = n.nextSibling) { if (tag(n, 'br')) { n.remove(); break; } run.push(n); }
      for (const n of run.splice(0)) if (isText(n) ? n.length === 0 : isEl(n) && !isThing(n) && canEdit(n) && !n.textContent && !downs(n).some((x) => isThing(x) || tag(x, 'br'))) n.remove(); else run.push(n);
      if (run.length) {
        const k = climb(a, i, first), after = first.childNodes[k], look = carried(last, first);
        if (tag(after, 'br')) after.remove();
        let holder = null;
        if (look.length) {
          holder = make('span');
          for (const [p, v] of look) holder.style.setProperty(p, v);
          if (run.length === 1 && isEl(run[0]) && run[0].localName === 'span') { for (const [p, v] of look) if (!run[0].style.getPropertyValue(p)) run[0].style.setProperty(p, v); holder = null; } else holder.append(...run);
        }
        const ref = first.childNodes[k] ?? null, was = a;
        for (const n of holder ? [holder] : run) first.insertBefore(n, ref);
        done();
        if (!a.isConnected || isBare(a) && a !== first) { a = first; i = k; }
        s.setStart(a, i); s.collapse(true);
        if (a === first && was !== a) prune(was, first);
      }
      if (fresh && isText(run[0]) && !keepsSpaces(run[0])) run[0].replaceData(0, run[0].data.search(/[^\t\n\r ]|$/), '');
      if (last.isConnected && !isHost(last) && !last.contains(first) && noneSeen(last)) { const p = last.parentNode; last.remove(); prune(p, first, true); }
      if (above && !above.isConnected && line(beyond)) first.insertBefore(make('br'), beyond);
    }
  }
  done();
  // Nothing is left of what the text was in.
  while (!isHost(a) && canEdit(a) && isInline(a) && (isText(a) ? a.length === 0 : isBare(a) && !isThing(a))) { const p = a.parentNode; i = indexOf(a); a.remove(); a = p; }
  if (!within(a)) return;
  const box = lineOf(a), root = hostOf(a);
  let hollow = false;
  if (box.isConnected && (starts || atEdge(a, i, true)) && atEdge(a, i, false)) {
    const near = seek(a, i, false);
    hollow = near.crossed || near.what !== 'thing';
  }
  if (hollow && isBlock(root)) {
    const boxes = [...ups(box)].filter((x) => x !== root && root.contains(x));
    if (root.textContent.trim() === '' && boxes.every((x) => x.localName === 'div' && x.attributes.length === 0) && [...root.querySelectorAll('*')].every((x) => boxes.includes(x) || tag(x, 'br'))) { root.replaceChildren(); a = root; i = 0; }
    const near = isText(a) ? null : a.childNodes[i];
    if (!tag(near, 'br')) { if (isText(a)) { i = climb(a, i, a.parentNode); a = box; } a.insertBefore(make('br'), a.childNodes[i] ?? null); }
    collapse(a, i);
    restoreLooks(how);
    return;
  }
  caretAt(a, i);
  if (!dress.isConnected && isInline(dress)) { restoreLooks(how); return; }
  r = active();
  if (same && isText(r.startContainer) && !keepsSpaces(r.startContainer)) {
    const t = r.startContainer, k = r.startOffset;
    if (k > 0 && /^[\t\n\r ]+$/.test(t.data.slice(0, k)) && atEdge(t, k, true)) t.deleteData(0, k);
    r = active();
  }
  if (same) balance(r.startContainer, r.startOffset); else saveSpaces(r.startContainer, r.startOffset);
  collapse(r.startContainer, r.startOffset);
}

/** How much one press of a key takes out of a text. */
function oneBefore(s, i) {
  const last = [...new Intl.Segmenter().segment(s.slice(Math.max(0, i - 64), i))].at(-1)?.segment ?? '';
  if (/\p{Extended_Pictographic}|\p{Regional_Indicator}/u.test(last)) return last.length;
  return i > 1 && /[\udc00-\udfff]/.test(s[i - 1]) && /[\ud800-\udbff]/.test(s[i - 2]) ? 2 : 1;
}
const oneAfter = (s, i) => new Intl.Segmenter().segment(s.slice(i, i + 64))[Symbol.iterator]().next().value?.segment.length ?? 0;
/** Something that goes as a whole. */
const isWhole = (n) => tag(n, 'br', 'hr') || isThing(n) || isEl(n) && !canEdit(n) || isEl(n) && /^inline-/.test(display(n)) && !n.firstChild;

function deleteBack() {
  const r = active();
  if (!r.collapsed) { if (deleteSelection({ backward: true }) !== false) return true; collapseTo(true); }
  return deleteNear(true);
}
function deleteOn() {
  const r = active();
  if (!r.collapsed) { if (deleteSelection() !== false) return true; collapseTo(true); }
  return deleteNear(false);
}
function deleteNear(back) {
  const { startContainer: n, startOffset: i } = active();
  let s = seek(n, i, back);
  if (!back && s.what === 'thing' && !s.crossed && tag(s.n.childNodes[s.i], 'br') && isLastBreak(s.n.childNodes[s.i])) s = seek(s.n, s.i + 1, false);
  const cut = (a, k, b, l) => { if (back) spanTo(a, k, b, l); else spanTo(b, l, a, k); deleteSelection({ backward: back, wide: false }); return true; };
  if (s.what === 'char') {
    const size = softOf(s.n).test(s.n.data[back ? s.i - 1 : s.i]) ? 1 : back ? oneBefore(s.n.data, s.i) : oneAfter(s.n.data, s.i);
    return cut(s.n, back ? s.i - size : s.i + size, n, i);
  }
  if (s.what === 'table') { spanTo(s.n, back ? s.i - 1 : s.i, s.n, back ? s.i : s.i + 1); return true; }
  if (s.what === 'thing') {
    const c = s.n.childNodes[back ? s.i - 1 : s.i], p = c.parentNode;
    if (!canEdit(c) && !within(p)) return true;
    if (s.crossed && !canEdit(c)) { const far = seek(s.n, back ? s.i - 1 : s.i + 1, back); if (far.what === 'line') return cut(far.n, far.i, n, i); }
    if (s.crossed || isBlock(c)) { const at = newRange(n, i, n, i); c.remove(); caretAt(at.startContainer, at.startOffset); return true; }
    return cut(s.n, back ? s.i - 1 : s.i + 1, n, i);
  }
  if (s.what === 'line') return cut(s.n, s.i, n, i);
  if (!back || tag(s.n, 'td', 'th')) return true;
  // At the very start: out of lists and quotes.
  const item = up(n, (x) => tag(x, 'li', 'dt', 'dd') && canEdit(x) && together(x, n));
  if (item) {
    const v = record([item]);
    split([item]);
    restore(v);
    fixAbove(tag(item, 'dd', 'dt') && !allowedAbove(item) ? rename(item, separator) : item);
    return true;
  }
  if (up(n, (x) => canEdit(x) && together(x, n) && isIndent(x))) {
    for (const x of outermost(blocksOf(newRange(n, 0, n, 0)), (x) => canEdit(x) && !downs(x).some(canEdit))) outdent(x);
    return true;
  }
  const box = lineOf(n), root = hostOf(n);
  if (box !== root && noneSeen(root) && !root.textContent) { root.replaceChildren(); collapse(root, 0); }
  return true;
}

// ---- indenting and lists -------------------------------------------------

const isIndent = (e) => tag(e, 'blockquote') || tag(e, 'div') && written(e).some(([k]) => /^margin/.test(k));
const isPlainIndent = (e) => isIndent(e) && ownAttributes(e, ['style', 'dir']) && written(e).every(([k]) => /^(margin|border|padding)/.test(k));
function indent(list) {
  const p = list[0]?.parentNode;
  if (!p) return;
  if (tag(p, 'ol', 'ul')) { const t = p.localName; wrap(list, (e) => tag(e, t), () => make(t)); return; }
  const e = wrap(list, isPlainIndent, () => make('blockquote'));
  if (e) fixAbove(e);
}
function outdent(n) {
  if (!canEdit(n)) return;
  if (isPlainIndent(n)) { takeOut(n); return; }
  if (isIndent(n)) {
    n.removeAttribute('dir');
    for (const p of ['margin', 'padding', 'border']) n.style.removeProperty(p);
    tidyStyle(n);
    rename(n, 'div');
    return;
  }
  let list, a;
  for (const test of [isPlainIndent, isIndent]) {
    list = [];
    for (a = n.parentNode; isEl(a) && canEdit(a) && !test(a) && !tag(a, 'ol', 'ul'); a = a.parentNode) list.push(a);
    if (a && canEdit(a) && test(a)) break;
  }
  const found = a && canEdit(a) && isIndent(a);
  if (tag(n, 'ol', 'ul') && !found) {
    for (const k of ['reversed', 'start', 'type']) n.removeAttribute(k);
    const kids = [...n.childNodes];
    if (n.attributes.length && !tag(n.parentNode, 'ol', 'ul')) rename(n, 'div'); else { const v = record(kids); takeOut(n); restore(v); }
    for (const k of kids) fixAbove(k);
    return;
  }
  if (!found) return;
  list.push(a);
  const top = a;
  while (list.length) {
    const p = list.pop(), kids = [...p.childNodes], at = kids.findIndex((k) => k === n || k === list.at(-1)), t = kids[at];
    if (isInline(t) && !tag(t, 'br') && tag(t.nextSibling, 'br')) t.nextSibling.remove();
    indent(kids.slice(0, at));
    indent([...p.childNodes].slice([...p.childNodes].indexOf(t) + 1));
  }
  outdent(top);
}
/** Puts lists that are in an item after it. */
function spread(li) {
  if (!tag(li, 'li') || !canEdit(li) || !canEdit(li.parentNode) && !isHost(li.parentNode)) return;
  let fresh = null;
  while ([...li.children].some((c) => tag(c, 'ol', 'ul'))) {
    const c = li.lastChild;
    if (tag(c, 'ol', 'ul') || !fresh && isText(c) && !/[^\t\n\f\r ]/.test(c.data)) { fresh = null; move(c, li.parentNode, li.nextSibling); } else {
      if (!fresh) { fresh = make('li'); insertAfter(fresh, li); }
      move(c, fresh, fresh.firstChild);
    }
  }
}
const itemsAround = () => { const r = active(); return [...new Set([...ups(r.startContainer), ...ups(r.endContainer)].filter((x) => tag(x, 'li')))]; };
function listState() {
  if (!active()) return 'none';
  const list = outermost(blocksOf(active()), (n) => canEdit(n) && !isIndent(n) && (tag(n, 'ol', 'ul') || tag(n.parentNode, 'ol', 'ul') || mayHold('li', n)));
  if (!list.length) return 'none';
  const part = (n, t) => tag(n, t) || tag(n.parentNode, t) || tag(n.parentNode, 'li') && tag(n.parentNode.parentNode, t);
  const holds = (n, t) => isEl(n) && n.querySelector(t) !== null;
  const all = (t, o) => list.every((n) => part(n, t) && !tag(n, o) && !holds(n, o)), some = (t) => list.some((n) => part(n, t) || holds(n, t));
  if (all('ol', 'ul')) return 'ol';
  if (all('ul', 'ol')) return 'ul';
  const o = some('ol'), u = some('ul');
  return o && u ? 'mixed' : o ? 'mixed ol' : u ? 'mixed ul' : 'none';
}
function toggleList(name) {
  const off = listState() === name, other = name === 'ol' ? 'ul' : 'ol', isList = (e) => tag(e, name);
  for (const li of itemsAround()) spread(li);
  const r = blocksOf(active());
  tracked.push(r);
  try {
    if (!off) for (const l of contained(r, (n) => canEdit(n) && tag(n, other))) {
      if ([l.previousSibling, l.nextSibling].some((s) => isList(s) && canEdit(s))) {
        const kids = [...l.childNodes], v = record(kids);
        split(kids); wrap(kids, isList); restore(v);
      } else rename(l, name);
    }
    let list = outermost(r, (n) => canEdit(n) && !isIndent(n) && (tag(n, 'ol', 'ul') || tag(n.parentNode, 'ol', 'ul') || mayHold('li', n)));
    if (off) {
      while (list.length) {
        const sub = [list.shift()];
        if (isList(sub[0])) { outdent(sub[0]); continue; }
        while (list.length && list[0] === sub.at(-1).nextSibling && !isList(list[0])) sub.push(list.shift());
        const v = record(sub);
        split(sub);
        for (const n of sub) fixAbove(n);
        restore(v);
      }
      return;
    }
    list = list.filter((n) => !tag(n, 'ol', 'ul') || tag(n.parentNode, 'ol', 'ul'));
    while (list.length) {
      const sub = [];
      while (!sub.length || list.length && list[0] === sub.at(-1).nextSibling) {
        const n = list.shift();
        if (tag(n, 'p', 'div')) sub.push(rename(n, 'li'));
        else if (tag(n, 'li', 'ol', 'ul')) sub.push(n);
        else {
          const some = [n];
          while (list.length && list[0] === some.at(-1).nextSibling && isInline(list[0]) && isInline(some.at(-1)) && !tag(some.at(-1), 'br')) some.push(list.shift());
          const li = wrap(some, NO, () => make('li'));
          if (li) sub.push(li); else if (!sub.length) break;
        }
      }
      if (!sub.length) continue;
      const p = sub[0].parentNode;
      if (isList(p) || sub.every((n) => tag(n, 'ol', 'ul'))) continue;
      if (tag(p, other)) { const v = record(sub); split(sub); wrap(sub, isList, () => make(name)); restore(v); continue; }
      const e = wrap(sub, isList, () => {
        const q = sub[0].parentNode, l = q.previousSibling;
        if (!canEdit(q) || !isPlainIndent(q) || !isList(l) || !canEdit(l)) return make(name);
        if (l.lastChild) spread(l.lastChild);
        if (!isList(l.lastChild) || !canEdit(l.lastChild)) l.append(make(name));
        return l.lastChild;
      });
      if (e) fixAbove(e);
    }
  } finally { tracked.splice(tracked.indexOf(r), 1); }
}
function alignment(n) {
  while (n && (!isEl(n) || /^(inline|none)$/.test(display(n)))) n = n.parentNode;
  if (!isEl(n)) return 'left';
  const v = styleOf(n, 'text-align').replace(/^-webkit-/, ''), right = styleOf(n, 'direction') === 'rtl';
  return v === 'start' ? right ? 'right' : 'left' : v === 'end' ? right ? 'left' : 'right' : /^(center|justify|right)$/.test(v) ? v : 'left';
}
function justify(how) {
  if (active().collapsed && lineOf(active().startContainer) !== hostOf(active().startContainer)) { alignBox(lineOf(active().startContainer), how); return; }
  const done = new Set(), loose = [];
  for (const n of contained(blocksOf(active()), canEdit)) {
    if (isEl(n) && isBlock(n) && (n.firstChild ? [...n.childNodes].some((c) => isBlock(c)) : tag(n, 'hr'))) continue;
    if (isText(n) && isInvisible(n)) continue;
    const box = isBlock(n) ? n : lineOf(n);
    if (box !== hostOf(n) && canEdit(box)) { if (!done.has(box)) { done.add(box); alignBox(box, how); } continue; }
    let top = n;
    while (top.parentNode !== box) top = top.parentNode;
    if (!loose.includes(top)) loose.push(top);
  }
  while (loose.length) {
    const sub = [loose.shift()];
    if (!sub[0].isConnected || alignment(sub[0].parentNode) === how || !mayHold(sub[0].parentNode, separator)) continue;
    while (loose.length && loose[0] === sub.at(-1).nextSibling && !tag(sub.at(-1), 'br')) sub.push(loose.shift());
    const e = wrap(sub, NO, () => make(separator));
    if (e) alignBox(e, how);
  }
}
/** Says on a block how its lines are aligned, if they are not so already. */
function alignBox(e, how) {
  if (alignment(e) === how) return;
  e.removeAttribute('align');
  e.style.setProperty('text-align', how);
}
/** What blocks have in them that is seen and can be edited. */
const leaves = () => active() ? contained(blocksOf(active()), (n) => !n.firstChild && canEdit(n) && isVisible(n)) : [];

// ---- commands ------------------------------------------------------------

/** Moves the caret out of a text that it is at an end of. */
function stepOut() {
  const { startContainer: n, startOffset: i } = active();
  if (isText(n) && (i === 0 || i === n.length)) collapse(n.parentNode, indexOf(n) + (i === 0 ? 0 : 1));
}
const insertHere = (n) => { active().insertNode(n); };
function newLine() {
  deleteSelection({ strip: false });
  const n = active().startContainer;
  if (!within(n) || !mayHold(isEl(n) ? n : n.parentNode, 'br')) return true;
  if (isText(n) && /^(pre|pre-wrap|pre-line|break-spaces)$/.test(styleOf(n.parentNode, 'white-space')) && isPlain(hostOf(n))) { insertRun('\n'); return true; }
  stepOut();
  const br = make('br');
  insertHere(br);
  collapse(br.parentNode, 1 + indexOf(br));
  if (isLastBreak(br)) { insertHere(make('br')); collapse(br.parentNode, 1 + indexOf(br)); }
  return true;
}
const LINE = ['address', 'div', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'listing', 'p', 'pre', 'xmp'], ITEMS = ['li', 'dt', 'dd'];
const isLine = (n) => tag(n, ...LINE, ...ITEMS);
const noneSeen = (e) => ![...e.childNodes].some(isVisible);
function newParagraph() {
  const how = overrides();
  deleteSelection();
  let { startContainer: n, startOffset: i } = active();
  if (!within(n)) return true;
  const root = hostOf(n);
  let box = lineOf(n);
  if (tag(box, 'td', 'th', 'caption', 'pre') || box === root && (isInline(root) || !mayHold(root, separator) && !tag(root, ...HEADINGS))) return newLine();
  if (tag(box, 'li') && isHollow(box) && !isHost(box.parentNode)) {
    split([box]);
    if (!box.firstChild) box.append(make('br'));
    fixAbove(box);
    return true;
  }
  /** The inline elements around the caret, again. */
  const shell = () => {
    let e = make('br');
    const link = up(n, (x) => tag(x, 'a'));
    if (link && box.contains(link) && !newRange(n, i, link, lengthOf(link)).cloneContents().querySelector('br') && (atEdge(n, i, true) || newRange(n, i, link, lengthOf(link)).toString() === '')) return e;
    for (let p = isText(n) ? n.parentNode : n; p !== box && p !== root; p = p.parentNode) { const t = p.cloneNode(false); t.removeAttribute('id'); t.append(e); e = t; }
    return e;
  };
  const inner = (e) => { let b = e; while (!tag(b, 'br')) b = b.firstChild; collapse(b.parentNode, indexOf(b)); };
  const near = isText(n) ? null : n.childNodes[i], back = seek(n, i, true);
  let on = seek(n, i, false);
  if (tag(near, 'br') && isLastBreak(near)) { const x = seek(n, i + 1, false); if (x.what === 'none' || box !== root && x.crossed) on = x; }
  const starts = back.crossed || back.what === 'none', ends = on.crossed || on.what === 'none';
  if (box === root) {
    const fresh = make(separator), nothing = starts && ends && !(on.what === 'none');
    if (ends && on.what === 'none') {
      if (starts && !root.querySelector('br')) root.append(make('br'));
      fresh.append(shell());
      root.append(fresh);
      inner(fresh);
    } else if (starts || nothing) {
      let top = isText(n) || n !== root ? n : root.childNodes[i];
      while (top.parentNode !== root) top = top.parentNode;
      fresh.append(make('br'));
      root.insertBefore(fresh, top);
      if (isText(n)) collapse(n, i); else caretAt(n, n === root ? indexOf(top) : i, true);
    } else {
      const at = climb(n, i, root);
      const rest = [...root.childNodes].slice(at), before = root.childNodes[at - 1];
      for (const x of rest) { if (isBlock(x) && canEdit(x)) break; fresh.append(x); }
      root.insertBefore(fresh, root.childNodes[at] ?? null);
      tidyCut(before, fresh);
      if (tag(before, 'br') && isExtraBreak(before)) insertAfter(make('br'), before);
      caretAt(fresh, 0, true);
    }
    restoreLooks(how);
    return true;
  }
  let inside = [box];
  if (tag(box, 'p', 'div')) { let o = box; while (!tag(o, ...ITEMS) && canEdit(o.parentNode) && tag(o.parentNode, 'p', 'div', ...ITEMS)) { o = o.parentNode; inside.push(o); } if (!tag(o, ...ITEMS)) inside = [box]; }
  if (!canEdit(box)) return newLine();
  const top = inside.at(-1), out = ends && [...inside.slice(0, -1)].every((x) => !x.nextElementSibling);
  if (starts && !ends || out && ends) {
    let e = shell();
    for (const x of inside) {
      const t = ends && tag(x, ...HEADINGS) ? make(separator) : x.cloneNode(false);
      t.append(e); e = t;
    }
    if (ends) { if (starts && noneSeen(box) && !box.querySelector('br')) box.append(make('br')); insertAfter(e, top); inner(e); } else { top.before(e); caretAt(n, i, true); }
    restoreLooks(how);
    return true;
  }
  const at = climb(n, i, box), before = box.childNodes[at - 1], twin = box.cloneNode(false);
  let e = twin;
  while (box.childNodes[at]) twin.append(box.childNodes[at]);
  let from = box;
  for (const x of inside.slice(1)) { const t = x.cloneNode(false); t.append(e); while (from.nextSibling) t.append(from.nextSibling); e = t; from = x; }
  insertAfter(e, top);
  tidyCut(before, twin);
  if (noneSeen(box)) box.append(make('br'));
  if (noneSeen(twin)) twin.append(make('br'));
  caretAt(twin, 0, true);
  restoreLooks(how);
  return true;
}
/** Sees to the white space where something was cut in two, and to what was left empty. */
function tidyCut(before, after) {
  const e = before && inside(before.parentNode, 1 + indexOf(before), true), s = inside(after, 0, false);
  if (isText(s[0])) { saveSpaces(s[0], 0); if (s[0].length === 0) prune(s[0], after); }
  if (e && isText(e[0])) { saveSpaces(e[0], e[0].length); if (e[0].length === 0) prune(e[0], lineOf(e[0])); }
}
/** Puts in a piece of text without line ends or runs of spaces. */
function insertRun(text) {
  let { startContainer: n, startOffset: i } = active();
  if (isText(n.childNodes?.[i - 1])) { n = n.childNodes[i - 1]; i = n.length; }
  if (isText(n.childNodes?.[i])) { n = n.childNodes[i]; i = 0; }
  const how = overrides();
  collapse(n, i);
  fixSpaces(n, i);
  ({ startContainer: n, startOffset: i } = active());
  if (isText(n)) { n.insertData(i, text); spanTo(n, i, n, i + text.length); } else {
    if (n.childNodes.length === 1 && isLastBreak(n.firstChild)) { n.firstChild.remove(); i = 0; }
    const t = document.createTextNode(text);
    insertHere(t);
    spanTo(t, 0, t, text.length);
  }
  restoreLooks(how);
  let r = active();
  fixSpaces(r.startContainer, r.startOffset, false);
  r = active();
  fixSpaces(r.endContainer, r.endOffset, false);
  collapseTo(true);
}
function insertText(value) {
  deleteSelection({ strip: false });
  if (!within(active().startContainer)) return true;
  for (const m of value.match(/\r\n|[\r\n]| |[^\r\n ]+/g) ?? []) {
    if (/^[\r\n]/.test(m)) newParagraph(); else insertRun(m);
  }
  return true;
}
function insertHtml(value) {
  deleteSelection();
  let r = active();
  if (!within(r.startContainer)) return true;
  if (isPlain(hostOf(r.startContainer))) {
    const d = new DOMParser().parseFromString(value, 'text/html');
    let t = '';
    const walk = (n) => {
      if (isText(n)) { t += n.data; return; }
      if (tag(n, 'br')) { t += '\n'; return; }
      if (tag(n, 'noscript', 'script', 'style', 'template')) return;
      const block = tag(n, ...PARAGRAPHS);
      if (block && t && !t.endsWith('\n')) t += '\n';
      for (const c of n.childNodes) walk(c);
      if (block && !t.endsWith('\n')) t += '\n';
    };
    for (const c of d.body?.childNodes ?? []) walk(c);
    return insertText(t.replace(/\n$/, ''));
  }
  // Not inside of the inline elements that the caret is at an end of.
  for (let e; e = up(active().startContainer, (x) => isEl(x)), e && !isHost(e) && canEdit(e) && isInline(e) && !tag(e, 'a');) {
    const { startContainer: m, startOffset: k } = active();
    if (newRange(e, 0, m, k).toString() === '') collapse(e.parentNode, indexOf(e)); else if (newRange(m, k, e, lengthOf(e)).toString() === '') collapse(e.parentNode, 1 + indexOf(e)); else { const p = e.parentNode; collapse(p, climb(m, k, p)); }
  }
  r = active();
  const f = r.createContextualFragment(value);
  const last = f.lastChild;
  if (!last) return true;
  // A paragraph becomes a part of the one that it is put in, and so do the first and the last of several.
  const whole = (n) => tag(n, 'p', 'div', ...HEADINGS) && !holdsBlocks(n), box = lineOf(r.startContainer);
  const tops = [...f.childNodes].filter((c) => isEl(c) || isText(c) && c.data.trim());
  if (tag(box, 'p', 'div', ...HEADINGS) && !isHost(box) && canEdit(box) && isBlock(box) && whole(tops[0]) && whole(tops.at(-1))) {
    if (tops.length === 1) { const kids = [...tops[0].childNodes]; if (kids.length) { f.replaceChildren(...kids); r.insertNode(f); collapse(...inside(kids.at(-1).parentNode, 1 + indexOf(kids.at(-1)), true)); return true; } } else {
      const at = climb(r.startContainer, r.startOffset, box), twin = box.cloneNode(false), end = [...tops.at(-1).childNodes];
      while (box.childNodes[at]) twin.append(box.childNodes[at]);
      tidyCut(box.childNodes[at - 1], twin);
      box.append(...tops[0].childNodes);
      twin.prepend(...end);
      tops[0].remove(); tops.at(-1).remove();
      f.append(twin);
      insertAfter(f, box);
      for (const b of [box, twin]) if (noneSeen(b)) b.append(make('br'));
      if (end.length) collapse(...inside(twin, end.length, true)); else collapse(twin, 0);
      return true;
    }
  }
  const all = downs(f), n = r.startContainer;
  if (isBlock(n)) for (const c of [...n.childNodes].slice(r.startOffset)) if (canEdit(c) && isProp(c)) c.remove();
  insertHere(f);
  const at = active().startContainer;
  if (isBlock(at) && noneSeen(at)) at.append(make('br'));
  if (last.parentNode) collapse(...(isInline(last) && !isWhole(last) ? inside(last.parentNode, 1 + indexOf(last), true) : [last.parentNode, 1 + indexOf(last)]));
  for (const x of all) if (x.isConnected) fixAbove(x);
  return true;
}
const toggle = (c, off) => (v) => { apply(c, stateOf(c) ? off : c === 'strikethrough' ? 'line-through' : c); return true; };
const script = (c) => () => { const on = stateOf(c); apply(c, null); if (!on) apply(c, c); return true; };
const colour = (c) => (v) => {
  if (!CSS.supports('color', v)) v = `#${v}`;
  if (plain(v) === null) return false;
  apply(c, v);
  return true;
};
const BLOCKS = ['blockquote', 'address', 'dd', 'div', 'dt', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'pre'];
const holdsBlocks = (n) => isEl(n) && downs(n).some((d) => tag(d, ...PARAGRAPHS));
function formatBlock(v) {
  v = v.replace(/^<(.*)>$/s, '$1').toLowerCase();
  if (![...BLOCKS, 'blockquote', 'article', 'aside', 'dl', 'footer', 'header', 'hgroup', 'main', 'nav', 'section'].includes(v)) return false;
  const list = outermost(blocksOf(active()), (n) => canEdit(n) && (tag(n, ...LINE, 'dd', 'dt') || mayHold('p', n)) && !holdsBlocks(n));
  const kept = record(list);
  for (const n of list) for (let a; a = up(n.parentNode, (x) => tag(x, ...BLOCKS) && canEdit(x) && together(x, n) && !holdsBlocks(x));) { const p = n.parentNode; split([n]); if (n.parentNode === p) break; }
  restore(kept);
  while (list.length) {
    let sub;
    if (isLine(list[0])) { const n = list.shift(); sub = [...n.childNodes]; const k = record(sub); takeOut(n); restore(k); } else {
      sub = [list.shift()];
      while (list.length && list[0] === sub.at(-1).nextSibling && !isLine(list[0]) && !tag(sub.at(-1), 'br')) sub.push(list.shift());
    }
    const e = wrap(sub, v === 'div' || v === 'p' ? NO : (x) => tag(x, v) && !x.attributes.length, () => make(v));
    if (e) fixAbove(e);
  }
  return true;
}
function blockName(n) {
  while (n.parentNode && canEdit(n.parentNode) && !tag(n, ...BLOCKS)) n = n.parentNode;
  return tag(n, ...BLOCKS) && canEdit(n) && !holdsBlocks(n) ? n.localName : '';
}
function indentAll() {
  for (const li of itemsAround()) spread(li);
  const list = outermost(blocksOf(active()), (n) => canEdit(n) && (mayHold('div', n) || mayHold('ol', n)));
  const first = list.find(isVisible);
  if (tag(first, 'li') && tag(first.parentNode, 'ol', 'ul')) {
    let s = first.previousSibling;
    while (isInvisible(s)) s = s.previousSibling;
    if (tag(s, 'li')) spread(s);
  }
  while (list.length) {
    const sub = [list.shift()];
    while (list.length && list[0] === sub.at(-1).nextSibling) sub.push(list.shift());
    indent(sub);
  }
  return true;
}
function outdentAll() {
  for (const li of itemsAround()) spread(li);
  const isList = (n) => tag(n, 'ol', 'ul');
  const list = outermost(blocksOf(active()), (n) => canEdit(n) && (!downs(n).some(canEdit) || isList(n) || tag(n, 'li') && isList(n.parentNode)));
  while (list.length) {
    while (list.length && (isList(list[0]) || !isList(list[0].parentNode))) outdent(list.shift());
    if (!list.length) break;
    const sub = [list.shift()];
    while (list.length && list[0] === sub.at(-1).nextSibling && !isList(list[0])) sub.push(list.shift());
    const v = record(sub);
    split(sub);
    for (const n of sub) fixAbove(n);
    restore(v);
  }
  return true;
}
function insertRule(v) {
  let { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = active();
  while (i === 0 && a.parentNode && !isHost(a)) { i = indexOf(a); a = a.parentNode; }
  while (j === lengthOf(b) && b.parentNode && !isHost(b)) { j = 1 + indexOf(b); b = b.parentNode; }
  spanTo(a, i, b, j);
  deleteSelection({ merge: false });
  if (!within(active().startContainer)) return true;
  stepOut();
  const hr = make('hr');
  if (v) hr.id = v;
  insertHere(hr);
  fixAbove(hr);
  collapse(hr.parentNode, 1 + indexOf(hr));
  return true;
}
function insertImage(v) {
  if (v === '') return false;
  deleteSelection({ strip: false });
  const { startContainer: n, startOffset: i } = active();
  if (!within(n)) return true;
  if (i === 0 && isBlock(n) && n.childNodes.length === 1 && tag(n.firstChild, 'br')) n.firstChild.remove();
  const img = make('img');
  img.setAttribute('src', v);
  insertHere(img);
  collapse(img.parentNode, 1 + indexOf(img));
  return true;
}
function fontSize(v) {
  const m = /^\s*([+-]?)(\d*\.?\d+(?:e[+-]?\d+)?)\s*$/i.exec(v);
  if (!m) return false;
  let n = parseInt(m[2], 10) || 0;
  n = m[1] === '+' ? n + 3 : m[1] === '-' ? 3 - n : n;
  apply('fontsize', SIZES[Math.min(7, Math.max(1, n)) - 1]);
  return true;
}
function link(v) {
  if (v === '') return false;
  const seen = new Set();
  for (const n of touched(active())) for (const a of ups(n.parentNode)) if (tag(a, 'a') && a.hasAttribute('href') && canEdit(a)) seen.add(a);
  for (const a of seen) a.setAttribute('href', v);
  apply('createlink', v);
  return true;
}
function unlink() {
  const r = active(), all = new Set([...contained(r), ...ups(r.startContainer), ...ups(r.endContainer)].filter((n) => tag(n, 'a') && n.hasAttribute('href')));
  for (const a of all) clear(a, 'unlink');
  return true;
}
const PLAIN = 'abbr acronym b bdi bdo big blink cite code dfn em font i ins kbd mark nobr q s samp small span strike strong sub sup tt u var'.split(' ');
function removeFormat() {
  const goes = (n) => tag(n, ...PLAIN) && !tag(n, 'abbr', 'bdi', 'bdo', 'blink') && canEdit(n) && display(n) !== 'none';
  for (const e of touched(active(), goes)) unwrap(e);
  if (active().collapsed) { for (const c of RECORDED) apply(c, null); return true; }
  splitEnds();
  for (const n of touched(active(), canEdit)) while (goes(n.parentNode) && together(n, n.parentNode)) { const p = n.parentNode; split([n]); if (n.parentNode === p) break; }
  for (const c of RECORDED) apply(c, null);
  return true;
}
function selectAll() {
  const s = selection(), r = active(), host = (r && hostOf(r.startContainer)) ?? hostOf(N.activeElement()), to = host ?? document.body ?? document.documentElement;
  if (to) s.selectAllChildren(to); else s.removeAllRanges();
  return true;
}
const mixed = (c) => { const l = formattable().map((n) => look(n, c)); return l.some((v) => !alike(c, v, l[0])); };
const lookHere = (c) => { const n = formattable()[0] ?? active()?.startContainer; return n ? look(n, c) : null; };
const inline = (type, act, c) => ({ type, act, mixed: () => mixed(c), value: () => lookHere(c) ?? '' });
const mark = (type, act, c, off = ON[c]) => ({
  type, act,
  mixed: () => { const l = formattable().map((n) => look(n, c)); return l.some((v) => off.includes(v)) && l.some((v) => !off.includes(v)) || l.includes('mixed'); },
  state: () => { const l = formattable(); return l.length ? l.every((n) => off.includes(look(n, c))) : active() !== null && off.includes(look(active().startContainer, c)); },
});
const aligned = (type, how) => ({
  type, keep: true, act: () => { justify(how); return true; },
  mixed: () => { const l = leaves().map(alignment); return l.includes(how) && l.some((v) => v !== how); },
  state: () => { const l = leaves().map(alignment); return l.length > 0 && l.every((v) => v === how); },
  value: () => { const n = leaves()[0]; return n ? alignment(n) : ''; },
});
const listing = (type, name) => ({ type, keep: true, act: () => { toggleList(name); return true; }, mixed: () => /^mixed/.test(listState()) && listState() !== `mixed ${name === 'ol' ? 'ul' : 'ol'}`, state: () => listState() === name });
// `type`: what events say. `rich`: not where only plain text goes, which is
// the rule. `keep`: what the next text looks like stays.
const COMMANDS = {
  __proto__: null,
  backcolor: inline('', colour('backcolor'), 'backcolor'),
  bold: mark('formatBold', toggle('bold', 'normal'), 'bold'),
  createlink: { type: 'insertLink', act: link },
  fontname: inline('', (v) => { apply('fontname', v); return true; }, 'fontname'),
  fontsize: { ...inline('', fontSize, 'fontsize'), value: () => { const v = lookHere('fontsize'); return v === null ? '' : legacySize(parseFloat(v)); } },
  forecolor: inline('', colour('forecolor'), 'forecolor'),
  hilitecolor: inline('', colour('hilitecolor'), 'hilitecolor'),
  italic: mark('formatItalic', toggle('italic', 'normal'), 'italic'),
  removeformat: { type: 'formatRemove', act: removeFormat },
  strikethrough: mark('formatStrikeThrough', toggle('strikethrough', null), 'strikethrough'),
  subscript: mark('formatSubscript', script('subscript'), 'subscript'),
  superscript: mark('formatSuperscript', script('superscript'), 'superscript'),
  underline: mark('formatUnderline', toggle('underline', null), 'underline'),
  unlink: { type: '', act: unlink },
  delete: { type: 'deleteContentBackward', act: deleteBack, keep: true, plain: true },
  forwarddelete: { type: 'deleteContentForward', act: deleteOn, keep: true, plain: true },
  formatblock: { type: '', act: formatBlock, keep: true, mixed: () => new Set(leaves().map(blockName)).size > 1, value: () => { const n = leaves()[0]; return n ? blockName(n) : ''; } },
  indent: { type: 'formatIndent', act: indentAll, keep: true },
  outdent: { type: 'formatOutdent', act: outdentAll, keep: true },
  inserthorizontalrule: { type: '', act: insertRule, keep: true },
  inserthtml: { type: '', act: insertHtml, keep: true, plain: true },
  insertimage: { type: '', act: insertImage, keep: true },
  insertlinebreak: { type: 'insertLineBreak', act: newLine, keep: true, plain: true },
  insertorderedlist: listing('insertOrderedList', 'ol'),
  insertunorderedlist: listing('insertUnorderedList', 'ul'),
  insertparagraph: { type: 'insertParagraph', act: newParagraph, keep: true, plain: true },
  inserttext: { type: 'insertText', act: insertText, plain: true },
  justifycenter: aligned('formatJustifyCenter', 'center'),
  justifyfull: aligned('formatJustifyFull', 'justify'),
  justifyleft: aligned('formatJustifyLeft', 'left'),
  justifyright: aligned('formatJustifyRight', 'right'),
};
/** Commands that are for the page and not for what is edited. */
const OTHERS = {
  __proto__: null,
  copy: { on: () => true, act: () => clipCommand('copy') },
  cut: { on: () => fieldHere() || editedHere() !== null, act: () => clipCommand('cut') },
  paste: { on: () => false, act: () => false },
  undo: { on: () => fieldHere() ? N.fieldCan('historyUndo') : history.undo.length > 0 && editedHere() !== null, act: () => takeBack('undo', false) },
  redo: { on: () => fieldHere() ? N.fieldCan('historyRedo') : history.redo.length > 0 && editedHere() !== null, act: () => takeBack('redo', false) },
  selectall: { on: () => true, act: () => fieldHere() ? N.fieldEdit('selectAll', '') : selectAll() },
  stylewithcss: { on: () => true, act: (v) => { withCss = v.toLowerCase() !== 'false'; return true; }, state: () => withCss },
  usecss: { on: () => true, act: (v) => { withCss = v.toLowerCase() === 'false'; return true; } },
  defaultparagraphseparator: { on: () => true, act: (v) => { v = v.toLowerCase(); if (v !== 'p' && v !== 'div') return false; separator = v; return true; }, value: () => separator },
};

/** What is edited where the selection is, if a command may change it. */
function editedHere(c) {
  const r = active(), h = r && hostOf(r.startContainer);
  if (!h || hostOf(r.endContainer) !== h || contexts.has(h) || c && !c.plain && isPlain(h)) return null;
  return h;
}
const fieldHere = () => N.fieldHere();
/** Commands that also work in text fields, and what they do there. */
const IN_FIELDS = { __proto__: null, inserttext: 'insertText', inserthtml: 'insertText', insertparagraph: 'insertLineBreak', insertlinebreak: 'insertLineBreak', delete: 'deleteContentBackward', forwarddelete: 'deleteContentForward' };
const find = (name) => { name = `${name}`.toLowerCase(); return [COMMANDS[name] ?? OTHERS[name], name]; };
function isEnabled(name) {
  const [c, n] = find(name);
  if (!c) return false;
  if (c.on) return c.on();
  return fieldHere() ? n in IN_FIELDS : editedHere(c) !== null;
}
function stateOf(name) { const [c, n] = find(name); return c?.state ? stateSet(n) ?? c.state() : false; }
function valueOf(name) {
  const [c, n] = find(name);
  if (!c) return '';
  if (!c.value) return c.state && c.type !== undefined ? isEnabled(n) ? `${stateOf(n)}` : '' : '';
  const v = valueSet(n);
  if (v !== undefined) return n === 'fontsize' ? legacySize(parseFloat(pixels(v))) : v;
  return c.value();
}
function run(c, value) {
  const how = c.keep ? overrides() : null, done = c.act(value);
  if (how?.length && active()?.collapsed) restoreLooks(how);
  return done;
}
/** Has the selection start and end in text where it can. */
function settle() {
  const s = selection();
  if (!s.rangeCount || s.isCollapsed) return;
  const r = active(), [a, i] = inside(r.startContainer, r.startOffset, false), [b, j] = inside(r.endContainer, r.endOffset, true);
  if (!isText(a) || !isText(b) || order(a, i, b, j) >= 0 || a === r.startContainer && b === r.endContainer) return;
  if (s.anchorNode === r.startContainer && s.anchorOffset === r.startOffset) spanTo(a, i, b, j); else spanTo(b, j, a, i);
}
/** `document.execCommand`. */
function command(name, value) {
  const [c, n] = find(name);
  if (!c || !isEnabled(n)) return false;
  if (c.on) return c.act(value) !== false;
  if (fieldHere()) { if (n === 'inserthtml') { const d = new DOMParser().parseFromString(value, 'text/html'); value = d.body?.textContent ?? ''; } return N.fieldEdit(IN_FIELDS[n], value); }
  const host = editedHere(c);
  settle();
  if (!recorded(host, n === 'inserttext' ? 'typed' : n, () => run(c, value))) return false;
  tell(host, 'input', c.type, n === 'inserttext' ? value : null);
  return true;
}
const query = {
  supported: (n) => find(n)[0] !== undefined, enabled: isEnabled,
  indeterm: (n) => (fieldHere() || editedHere()) ? find(n)[0]?.mixed?.() ?? false : false,
  state: (n) => find(n)[0]?.type !== undefined && (fieldHere() || !editedHere()) ? false : stateOf(n),
  value: (n) => find(n)[0]?.type !== undefined && (fieldHere() || !editedHere()) ? '' : valueOf(n),
};

// ---- events --------------------------------------------------------------

/** Tells the page of a change. Returns whether it may go on. */
function tell(host, kind, inputType, data = null, { dataTransfer = null, ranges = [] } = {}) {
  if (!host.isConnected) return true;
  const e = new InputEvent(kind, { inputType, data, dataTransfer, bubbles: true, composed: true, cancelable: kind === 'beforeinput', view: global });
  T.targetRanges.set(e, ranges);
  const go = N.fire(host, e);
  T.targetRanges.delete(e);
  return go;
}
const still = (r) => new StaticRange({ startContainer: r.startContainer, startOffset: r.startOffset, endContainer: r.endContainer, endOffset: r.endOffset });

// ---- taking back ---------------------------------------------------------

const history = { undo: [], redo: [] };
let watched = 0;
/** Notes how `f` changes what is in an element. */
function watching(host, f) {
  const w = new MutationObserver(() => {});
  w.observe(host, { subtree: true, childList: true, attributes: true, attributeOldValue: true, characterData: true, characterDataOldValue: true });
  watched++;
  try { const done = f(); return [done, w.takeRecords()]; } finally { watched--; w.disconnect(); }
}
const spot = () => { const s = selection(); return s?.rangeCount ? [s.anchorNode, s.anchorOffset, s.focusNode, s.focusOffset] : null; };
const isSpot = (a, b) => a && b && a.every((v, i) => v === b[i]);
function recorded(host, kind, f) {
  if (watched) return f();
  const from = spot(), [done, records] = watching(host, f);
  if (records.length) {
    const last = history.undo.at(-1), to = spot();
    if (kind === 'typed' && last?.kind === 'typed' && last.host === host && isSpot(last.to, from) && !history.redo.length) { last.records.push(...records); last.to = to; } else {
      history.undo.push({ host, kind, records, from, to });
      if (history.undo.length > 500) history.undo.shift();
    }
    history.redo.length = 0;
  }
  return done;
}
/** Has everything that has changed be what it was before. */
function reverse(records) {
  for (const r of [...records].reverse()) {
    const t = r.target;
    if (r.type === 'characterData') t.data = r.oldValue;
    else if (r.type === 'attributes') { if (r.oldValue === null) t.removeAttributeNS(r.attributeNamespace, r.attributeName); else t.setAttributeNS(r.attributeNamespace, r.attributeName, r.oldValue); } else {
      for (const n of r.addedNodes) if (n.parentNode === t) n.remove();
      const ref = r.nextSibling?.parentNode === t ? r.nextSibling : r.previousSibling?.parentNode === t ? r.previousSibling.nextSibling : r.previousSibling ? null : t.firstChild;
      for (const n of r.removedNodes) t.insertBefore(n, ref);
    }
  }
}
function takeBack(which, ask = true) {
  if (fieldHere()) return N.fieldEdit(which === 'undo' ? 'historyUndo' : 'historyRedo', '');
  const type = which === 'undo' ? 'historyUndo' : 'historyRedo', other = which === 'undo' ? 'redo' : 'undo', host = editedHere() ?? hostOf(N.activeElement());
  const step = history[which].at(-1);
  if (ask && host && !tell(host, 'beforeinput', type)) return false;
  if (!step || step !== history[which].at(-1)) return false;
  history[which].pop();
  const [, records] = watching(step.host, () => reverse(step.records));
  history[other].push({ ...step, records });
  const to = which === 'undo' ? step.from : step.to;
  if (to?.[0].isConnected && to[2].isConnected) try { selection().setBaseAndExtent(...to); } catch { }
  tell(step.host, 'input', type);
  return true;
}

// ---- copying and pasting -------------------------------------------------

const bytes = T.encodeText, decode = (b) => new TextDecoder().decode(b);
const AROUND = ['a', 'b', 'i', 'u', 's', 'em', 'strong', 'strike', 'sub', 'sup', 'font', 'code', 'mark', 'small', 'big', 'span', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'pre', 'li', 'ol', 'ul', 'table', 'tbody', 'thead', 'tr'];
/** The selection as HTML, with the marks that are around it. */
function selectedHtml() {
  const r = active();
  if (!r || r.collapsed) return '';
  let box = make('div'), a = r.commonAncestorContainer;
  const host = hostOf(a);
  box.append(r.cloneContents());
  for (const e of box.querySelectorAll('script, noscript, title, meta')) e.remove();
  // Lists and tables only make sense whole, and headings only if all of them is copied.
  for (a = isEl(a) ? a : a.parentNode; isEl(a) && a !== host && a.localName !== 'body'; a = a.parentNode) {
    if (!tag(a, ...AROUND)) continue;
    if (tag(a, 'pre', 'li', ...HEADINGS) && a.textContent !== `${selection()}`) continue;
    if (tag(a, 'ol', 'ul') && ![...box.children].some((c) => tag(c, 'li'))) continue;
    if (tag(a, 'table', 'tbody', 'thead', 'tr') && ![...box.children].some((c) => tag(c, 'tr', 'td', 'th', 'tbody', 'thead', 'tfoot'))) continue;
    const e = a.cloneNode(false), outer = make('div');
    e.removeAttribute('id'); e.removeAttribute('contenteditable');
    e.append(...box.childNodes); outer.append(e); box = outer;
  }
  for (const e of box.querySelectorAll('[href], [src]')) for (const k of ['href', 'src']) if (e.hasAttribute(k) && !e.getAttribute(k).startsWith('#')) try { e.setAttribute(k, new T.URL(e.getAttribute(k), document.baseURI).href); } catch { }
  return box.innerHTML;
}
/** Takes out of HTML from elsewhere what could do something here. */
function harmless(html) {
  const d = new DOMParser().parseFromString(html, 'text/html');
  const whole = html.match(/<!--StartFragment-->([^]*)<!--EndFragment-->/);
  if (whole && !/<t[rd]\b/i.test(whole[1])) d.body.innerHTML = whole[1];
  for (const e of d.querySelectorAll('script, noscript, style, title, meta, link, base, iframe, frame, frameset, object, embed, applet, template')) e.remove();
  const w = d.createTreeWalker(d.body, 128), notes = [];
  while (w.nextNode()) notes.push(w.currentNode);
  for (const n of notes) n.remove();
  for (const e of d.body.querySelectorAll('*')) for (const k of e.getAttributeNames()) if (/^on|^srcdoc$/i.test(k) || /^(href|src|action|formaction|xlink:href)$/i.test(k) && /^[\s\0-\x1f]*javascript:/i.test(e.getAttribute(k))) e.removeAttribute(k);
  return d.body.innerHTML;
}
const targetOf = () => { const f = N.activeElement(); if (fieldHere()) return f; const n = active()?.startContainer; return (isEl(n) ? n : n?.parentElement) ?? f ?? document.body ?? document.documentElement; };
const put = (data) => { const l = []; for (const t of data.types) if (t !== 'Files') l.push(t, bytes(data.getData(t))); if (l.length) N.setClip(l); };
function take() {
  const l = N.clip(), data = new DataTransfer();
  for (let i = 0; i < l.length; i += 2) {
    if (/^text\//.test(l[i])) data.setData(l[i], l[i] === 'text/plain' ? decode(l[i + 1]).replace(/\r\n/g, '\n') : decode(l[i + 1])); else if (/^image\//.test(l[i])) data.items.add(new T.File([l[i + 1]], `image.${l[i].slice(6)}`, { type: l[i] }));
  }
  return data;
}
/** What Ctrl+C, X and V do. Returns whether there was something to do. */
function clipCommand(kind) {
  const target = targetOf(), data = kind === 'paste' ? take() : new DataTransfer();
  const go = N.fire(target, new ClipboardEvent(kind, { clipboardData: data, bubbles: true, cancelable: true, composed: true }));
  if (!go) { if (kind !== 'paste') put(data); return true; }
  const field = fieldHere();
  if (kind === 'paste') {
    if (field) { const t = data.getData('text/plain'); return t !== '' && N.fieldEdit('insertFromPaste', t); }
    paste(data);
    return true;
  }
  const text = field ? N.fieldText() : `${selection() ?? ''}`;
  if (text === '') return kind === 'copy' && !field;
  const l = ['text/plain', bytes(text.replace(/\r?\n/g, '\r\n'))], host = field ? null : contextHost() ?? editedHere();
  if (kind === 'cut' && !field && (!host || contexts.has(host))) { if (host) typed('deleteByCut', ''); return true; }
  if (!field) l.push('text/html', bytes(selectedHtml()));
  N.setClip(l);
  if (kind === 'cut') { if (field) N.fieldEdit('deleteByCut', ''); else typed('deleteByCut', ''); }
  return true;
}
function paste(data) {
  const ctx = contextHost(), text = data.getData('text/plain');
  if (ctx) { typed('insertFromPaste', text); return; }
  const host = editedHere();
  if (!host) return;
  const html = isPlain(host) ? '' : harmless(data.getData('text/html')), given = new DataTransfer();
  if (text) given.setData('text/plain', text);
  if (html) given.setData('text/html', html);
  if (!html && !text) return;
  const how = isPlain(host) ? [text] : [null, { dataTransfer: given }];
  if (!tell(host, 'beforeinput', 'insertFromPaste', how[0], { ...how[1], ranges: [still(active())] }) || !editedHere()) return;
  recorded(host, 'paste', () => { if (html) insertHtml(html); else pasteText(host, text); });
  tell(host, 'input', 'insertFromPaste', ...how);
}
function pasteText(host, text) {
  if (!isPlain(host)) { insertText(text); return; }
  text.split(/\r\n|\r|\n/).forEach((l, i) => { if (i) newLine(); if (l) insertText(l); });
}

// ---- keys ----------------------------------------------------------------

const MOVES = { __proto__: null, ArrowLeft: ['left', 'character'], ArrowRight: ['right', 'character'], ArrowUp: ['backward', 'line'], ArrowDown: ['forward', 'line'], Home: ['backward', 'lineboundary'], End: ['forward', 'lineboundary'] };
const FAR = { __proto__: null, ArrowLeft: ['left', 'word'], ArrowRight: ['right', 'word'], ArrowUp: ['backward', 'paragraph'], ArrowDown: ['forward', 'paragraph'], Home: ['backward', 'documentboundary'], End: ['forward', 'documentboundary'] };
/** The element with an EditContext that hears of keys now. */
function contextHost() { const h = hostOf(N.activeElement()); return h && contexts.has(h) ? h : null; }
const KEYS = { __proto__: null, insertText: 'inserttext', insertParagraph: 'insertparagraph', insertLineBreak: 'insertlinebreak', deleteContentBackward: 'delete', deleteContentForward: 'forwarddelete', deleteWordBackward: 'delete', deleteWordForward: 'forwarddelete', deleteByCut: 'delete', formatBold: 'bold', formatItalic: 'italic', formatUnderline: 'underline' };
/** What a key would delete if nothing is selected. */
function reach(what) {
  const s = selection(), from = spot();
  s.modify('extend', what.endsWith('Backward') ? 'backward' : 'forward', what.includes('Word') ? 'word' : 'character');
  const r = active().cloneRange();
  s.setBaseAndExtent(...from);
  return r;
}
/** Does what a key means where the focus is. */
function typed(what, text) {
  const focus = N.activeElement() ?? (N.design() ? document.documentElement : null), h = hostOf(focus);
  if (what === 'move') {
    if (tag(h, 'canvas')) return true;
    const m = /^(\w+?)(\+?)(\*?)$/.exec(text), dir = (m[3] ? FAR : MOVES)[m[1]];
    if (dir) selection().modify(m[2] ? 'extend' : 'move', ...dir);
    return true;
  }
  if (h && contexts.has(h)) { driven.get(contexts.get(h))(h, what, text); return true; }
  if (what === 'historyUndo' || what === 'historyRedo') { takeBack(what === 'historyUndo' ? 'undo' : 'redo'); return true; }
  if (what === 'selectAll') return selectAll();
  if (h && !(active() && hostOf(active().startContainer) === h)) { const s = selection(); if (!s.rangeCount || !hostOf(s.anchorNode)) s.collapse(h, h.childNodes.length); }
  const c = COMMANDS[KEYS[what]], host = c && editedHere(c);
  if (!host) return false;
  if (what === 'insertParagraph' && isPlain(host)) return typed('insertLineBreak', '');
  if (!active().collapsed) what = what.replace('Word', 'Content');
  const word = what.includes('Word'), gone = /^delete/.test(what) && active().collapsed ? reach(what) : active();
  const data = what === 'insertText' ? text : null;
  if (!tell(host, 'beforeinput', what, data, { ranges: [still(gone)] })) return true;
  if (!editedHere(c)) return true;
  if (word && active().collapsed) { const r = reach(what); selection().setBaseAndExtent(r.startContainer, r.startOffset, r.endContainer, r.endOffset); }
  recorded(host, what === 'insertText' ? 'typed' : what, () => run(c, text));
  tell(host, 'input', what, data);
  return true;
}

// ---- EditContext ---------------------------------------------------------

const uint = (v) => Number(v) >>> 0;
const rect = (v, what) => { if (!(v instanceof DOMRect)) throw new TypeError(`${what}: parameter 1 is not of type 'DOMRect'.`); return v; };
class EditContext extends EventTarget {
  #text; #start; #end; #host = null; #boundsStart = 0; #bounds = []; #stale = false;
  constructor(options = undefined) {
    super();
    const { selectionEnd = 0, selectionStart = 0, text = '' } = dictionary(options, 'EditContextInit');
    this.#end = uint(selectionEnd); this.#start = uint(selectionStart); this.#text = `${text}`;
    this.#clamp();
    driven.set(this, (...a) => this.#drive(...a));
  }
  #clamp() { this.#start = Math.min(this.#start, this.#text.length); this.#end = Math.min(this.#end, this.#text.length); }
  get text() { return this.#text; } get selectionStart() { return this.#start; } get selectionEnd() { return this.#end; }
  get characterBoundsRangeStart() { return this.#boundsStart; }
  characterBounds() { return this.#bounds.map((r) => DOMRect.fromRect(r)); }
  attachedElements() { return this.#host ? [this.#host] : []; }
  updateText(rangeStart, rangeEnd, text) {
    need(arguments, 3, 'updateText', 'EditContext');
    const a = uint(rangeStart), b = uint(rangeEnd), n = this.#text.length, [i, j] = [Math.min(a, b, n), Math.min(Math.max(a, b), n)];
    this.#text = this.#text.slice(0, i) + `${text}` + this.#text.slice(j);
    this.#clamp();
  }
  updateSelection(start, end) { need(arguments, 2, 'updateSelection', 'EditContext'); const a = uint(start), b = uint(end); this.#start = a; this.#end = b; this.#clamp(); }
  updateControlBounds(controlBounds) { need(arguments, 1, 'updateControlBounds', 'EditContext'); rect(controlBounds, "Failed to execute 'updateControlBounds' on 'EditContext'"); }
  updateSelectionBounds(selectionBounds) { need(arguments, 1, 'updateSelectionBounds', 'EditContext'); rect(selectionBounds, "Failed to execute 'updateSelectionBounds' on 'EditContext'"); }
  updateCharacterBounds(rangeStart, characterBounds) {
    need(arguments, 2, 'updateCharacterBounds', 'EditContext');
    const at = uint(rangeStart), what = "Failed to execute 'updateCharacterBounds' on 'EditContext'";
    if (characterBounds === null || typeof characterBounds !== 'object') throw new TypeError(`${what}: The provided value cannot be converted to a sequence.`);
    const l = sequence(characterBounds, what).map((r) => DOMRect.fromRect(rect(r, what)));
    this.#boundsStart = at; this.#bounds = l;
  }
  /** Joins it with an element, or has it told of a key. */
  #drive(host, what, text) {
    if (what === undefined) { this.#host = host; return; }
    const before = (data, ranges = []) => tell(host, 'beforeinput', what, data, { ranges });
    let from = Math.min(this.#start, this.#end), to = Math.max(this.#start, this.#end);
    if (what === 'insertText' || what === 'insertFromPaste') {
      const r = active(), here = r && host.localName !== 'canvas' && host.contains(r.startContainer) ? [still(r)] : host.localName === 'canvas' ? [] : [still(newRange(host, 0, host, 0))];
      if (!before(text, here)) return;
    } else {
      if (!before(null) || !/^delete/.test(what)) return;
      text = '';
    }
    from = Math.min(this.#start, this.#end); to = Math.max(this.#start, this.#end);
    if (text === '' && from === to) {
      const word = (s, back) => { const m = (back ? /\s*(?:[\p{L}\p{N}_]+|[^\p{L}\p{N}_\s]*)$/u : /^(?:[\p{L}\p{N}_]+|[^\p{L}\p{N}_\s]*)\s*/u).exec(s); return m?.[0].length ?? 0; };
      if (what.endsWith('Backward')) from -= from === 0 ? 0 : what.includes('Word') ? word(this.#text.slice(0, from), true) : oneBefore(this.#text, from);
      else if (what.endsWith('Forward')) to += what.includes('Word') ? word(this.#text.slice(to), false) : oneAfter(this.#text, to);
      if (from === to) return;
    }
    this.#text = this.#text.slice(0, from) + text + this.#text.slice(to);
    this.#start = this.#end = from + text.length;
    N.fire(this, new TextUpdateEvent('textupdate', { updateRangeStart: from, updateRangeEnd: to, text, selectionStart: this.#start, selectionEnd: this.#end }));
  }
}
Object.defineProperty(EditContext, 'length', { value: 0, configurable: true });
N.handlers(EditContext.prototype, ['textupdate', 'textformatupdate', 'characterboundsupdate', 'compositionstart', 'compositionend']);
expose('EditContext', EditContext);
const LONG = (v) => uint(v);
/** An event or thing with members that are only read. */
function withMembers(name, Base, members, more = '') {
  const kept = new WeakMap(), init = more || `${name}Init`;
  const read = (o) => { const d = dictionary(o, init), r = {}; for (const [k, conv, def] of [...members].sort((a, b) => a[0] < b[0] ? -1 : 1)) r[k] = d[k] === undefined ? def : conv(d[k], k); return r; };
  const cls = Base ? { [name]: class extends Base { constructor(type, options = undefined) { need(arguments, 1, null, name); super(type, options); kept.set(this, read(options)); } } }[name]
    : { [name]: class { constructor(options = undefined) { kept.set(this, read(options)); } } }[name];
  for (const [k] of members) if (k !== 'textFormats') Object.defineProperty(cls.prototype, k, { enumerable: true, configurable: true, get: { get() { const d = kept.get(this); if (!d) throw new TypeError('Illegal invocation'); return d[k]; } }.get });
  return [cls, kept];
}
const oneOf = (names, type) => (v, k) => { v = `${v}`; if (!names.includes(v)) throw new TypeError(`Failed to read the '${k}' property from 'TextFormatInit': The provided value '${v}' is not a valid enum value of type ${type}.`); return v; };
const [TextUpdateEvent] = withMembers('TextUpdateEvent', Event, [['updateRangeStart', LONG, 0], ['updateRangeEnd', LONG, 0], ['text', (v) => `${v}`, ''], ['selectionStart', LONG, 0], ['selectionEnd', LONG, 0]]);
const [TextFormat] = withMembers('TextFormat', null, [['rangeStart', LONG, 0], ['rangeEnd', LONG, 0], ['underlineStyle', oneOf(['none', 'solid', 'dotted', 'dashed', 'wavy'], 'UnderlineStyle'), 'none'], ['underlineThickness', oneOf(['none', 'thin', 'thick'], 'UnderlineThickness'), 'none']]);
const [TextFormatUpdateEvent, formats] = withMembers('TextFormatUpdateEvent', Event, [['textFormats', (v) => sequence(v, 'textFormats').map((f) => { if (!(f instanceof TextFormat)) throw new TypeError("Failed to convert value to 'TextFormat'."); return f; }), []]]);
extend(TextFormatUpdateEvent.prototype, { getTextFormats() { const d = formats.get(this); if (!d) throw new TypeError('Illegal invocation'); return [...d.textFormats]; } });
const [CharacterBoundsUpdateEvent] = withMembers('CharacterBoundsUpdateEvent', Event, [['rangeStart', LONG, 0], ['rangeEnd', LONG, 0]]);
expose('TextUpdateEvent', TextUpdateEvent); expose('TextFormat', TextFormat);
expose('TextFormatUpdateEvent', TextFormatUpdateEvent); expose('CharacterBoundsUpdateEvent', CharacterBoundsUpdateEvent);
const HOLDERS = ['article', 'aside', 'blockquote', 'body', 'canvas', 'div', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'main', 'nav', 'p', 'section', 'span'];
function setContext(e, ctx) {
  if (ctx !== null && ctx !== undefined && !driven.has(ctx)) throw new TypeError("Failed to set the 'editContext' property on 'HTMLElement': Failed to convert value to 'EditContext'.");
  ctx ??= null;
  const old = contextOf(e);
  if (old === ctx) return;
  if (ctx) {
    if (!HOLDERS.includes(e.localName) && !e.localName.includes('-')) throw error('NotSupportedError', "Failed to set the 'editContext' property on 'HTMLElement': This element does not support EditContext.");
    if (ctx.attachedElements().length) throw error('NotSupportedError', "Failed to set the 'editContext' property on 'HTMLElement': An EditContext can be only be associated with a single element.");
  }
  if (old) driven.get(old)(null);
  if (ctx) { contexts.set(e, ctx); driven.get(ctx)(e); } else contexts.delete(e);
  N.setEdited(e, ctx !== null);
}
return { command, query, typed, clipCommand, setContext, contextOf };
})
