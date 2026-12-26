// ---- commands and interest ------------------------------------------------

/** An element as something in another tree sees it. */
function seenFrom(e, from) {
  while (e) {
    const root = e.getRootNode();
    if (!root.host || from instanceof Node && holdsDeeply(root, from)) return e;
    e = root.host;
  }
  return null;
}
const holdsDeeply = (root, n) => { for (; n; n = n.parentNode ?? n.host) if (n === root) return true; return false; };
const sourceIn = (init, name) => {
  const { source = null } = dictionary(init, `${name}Init`);
  if (source !== null && !(source instanceof Element)) throw new TypeError(`Failed to construct '${name}': Failed to read the 'source' property from '${name}Init': Failed to convert value to 'Element'.`);
  return source;
};
class CommandEvent extends Event {
  #source; #command;
  constructor(type, init = undefined) {
    need(arguments, 1, null, 'CommandEvent');
    super(type, init);
    const { command = '' } = dictionary(init, 'CommandEventInit');
    this.#command = `${command}`; this.#source = sourceIn(init, 'CommandEvent'); N.comesFrom(this, this.#source);
  }
  get source() { return this.#source && seenFrom(this.#source, this.currentTarget); }
  get command() { return this.#command; }
}
class InterestEvent extends Event {
  #source;
  constructor(type, init = undefined) { need(arguments, 1, null, 'InterestEvent'); super(type, init); this.#source = sourceIn(init, 'InterestEvent'); N.comesFrom(this, this.#source); }
  get source() { return this.#source && seenFrom(this.#source, this.currentTarget); }
}
if (N.isPage()) { expose('CommandEvent', CommandEvent); expose('InterestEvent', InterestEvent); }

if (N.isPage()) {
  const toggleSource = Object.getOwnPropertyDescriptor(global.ToggleEvent.prototype, 'source').get;
  extend(global.ToggleEvent.prototype, { get source() { const s = call(toggleSource, this); return s && seenFrom(s, this.currentTarget); } });
}
for (const n of ['HTMLButtonElement', 'HTMLAnchorElement', 'HTMLAreaElement', 'SVGAElement']) fill(cls(n), {
  get interestForElement() { return referred(this, 'interestfor'); }, set interestForElement(e) { refer(this, 'interestfor', e); },
});
/** Elements that the user shows interest in, with `{ target, timer }`. */
const interested = new Map();
/** For the pointer and the focus: what they are in, and what is to be shown. */
const attention = { hover: { path: [], next: null }, focus: { path: [], next: null } };
/** Whether the focus only comes back. */
let returning = false;
const interestOf = (e) => {
  if (!e.hasAttribute('interestfor') || !('interestForElement' in e)) return null;
  if (e.localName === 'button' ? e.matches(':disabled') : !(e.hasAttribute('href') || e.namespaceURI === 'http://www.w3.org/2000/svg' && e.hasAttributeNS('http://www.w3.org/1999/xlink', 'href'))) return null;
  return N.aimed(e.interestForElement);
};
const interestDelay = (e, end) => { const s = global.getComputedStyle(e).getPropertyValue(`interest-delay-${end}`); return s === 'normal' || s === '' ? 500 : parseFloat(s) * 1000; };
const setInterest = (e, t, on) => {
  if (on) interested.set(e, { target: t, timer: 0 }); else { clearTimeout(interested.get(e)?.timer); interested.delete(e); }
  N.setInterest(e, 1, on); N.setInterest(t, 2, on || [...interested.values()].some((s) => s.target === t));
};
const tellInterest = (type, source, target, cancelable) => N.fire(target, new InterestEvent(type, { source, cancelable, composed: true }));

function gainInterest(e) {
  const t = interestOf(e);
  if (!t || !e.isConnected || interested.has(e)) return;
  for (const [o, s] of [...interested]) if (!reaches([...upwards(e)], o, s, new Set())) loseInterest(o, true);
  if (!tellInterest('interest', e, t, true) || interestOf(e) !== t) return;
  setInterest(e, t, true);
  if (t.popover === null || t.popover === undefined) return;
  const s = popupOf(t);
  if (!isShown(t)) { openPopover(t, false, e); if (isShown(t)) s.interest = e; } else if (s.interest) { s.interest = s.invoker = e; }
}
/** Takes the interest away, unless a page may object and does. */
function loseInterest(e, cancelable) {
  const s = interested.get(e);
  if (!s) return;
  const t = s.target;
  if (!tellInterest('loseinterest', e, t, cancelable) && cancelable || interested.get(e) !== s) return;
  setInterest(e, t, false);
  if (interestOf(e) === t && t.popover !== null && isShown(t) && popupOf(t).interest === e) hidePopover(t, true, true, false);
}
/** A popover has been hidden, which ends the interest in it. */
function hiddenPopover(t, mode) {
  popupOf(t).interest = null;
  for (const [e, s] of [...interested]) if (s.target === t) { if (t.popover === mode && interestOf(e) === t) loseInterest(e, false); if (interested.has(e)) setInterest(e, t, false); }
}
const upwards = function* (n) { for (; n; n = flatParent(n)) yield n; };
const reaches = (l, e, s, seen) => {
  if (l.includes(e) || l.includes(s.target)) return true;
  seen.add(e);
  return [...interested].some(([o, x]) => !seen.has(o) && holds(s.target, o) && reaches(l, o, x, seen));
};
/** The pointer or the focus has gone to an element. */
register('attends', (how, n) => {
  const a = attention[how], before = a.path, path = [];
  for (let m = n; m; m = flatParent(m)) path.push(m);
  a.path = path;
  if (a.next && !path.includes(a.next.source)) { clearTimeout(a.next.timer); a.next = null; }
  for (const [e, s] of [...interested]) {
    // What is about something in the target belongs to it as well.
    const inside = (l, seen = new Set()) => reaches(l, e, s, seen);
    if (inside(path)) { clearTimeout(s.timer); s.timer = 0; } else if (inside(before) && !s.timer) s.timer = setTimeout(() => { s.timer = 0; loseInterest(e, true); }, interestDelay(e, 'end'));
  }
  const source = path.find((e) => e.nodeType === 1 && interestOf(e));
  if (source && !before.includes(source) && !interested.has(source) && a.next?.source !== source && !returning && (how === 'hover' || n.matches(':focus-visible'))) {
    clearTimeout(a.next?.timer);
    const target = interestOf(source);
    a.next = { source, timer: setTimeout(() => { a.next = null; if (interestOf(source) === target) gainInterest(source); }, interestDelay(source, 'start')) };
  }
  N.attending(interested.size > 0 || a.path.some((e) => e.nodeType === 1 && e.hasAttribute('interestfor')));
});

// ---- requests to close -----------------------------------------------------

/** What the user can close, in groups that go together: a page only gets one
 * more for each time that the user does something with it. */
const closing = { groups: [], allowed: 1, fresh: true, seen: 0, used: 0 };
const countActivations = () => { const n = N.activations(); if (n === closing.seen) return; closing.seen = n; if (closing.fresh) { closing.allowed++; closing.fresh = false; } };
function watchClose(cancel, close, enabled = () => true) {
  countActivations();
  const w = { cancel, close, enabled, busy: false }, g = closing.groups;
  if (g.length < closing.allowed || !g.length) g.push([w]); else g.at(-1).push(w);
  closing.fresh = true;
  return w;
}
const isWatched = (w) => closing.groups.some((g) => g.includes(w));
function endWatch(w) { closing.groups = closing.groups.map((g) => g.filter((x) => x !== w)).filter((g) => g.length); }
function closeWatched(w) { if (!isWatched(w) || !N.isActive()) return; endWatch(w); w.close(); }
/** Asks whether something may be closed, and closes it. Says whether the next
 * may be asked. */
function askToClose(w, byUser) {
  if (!isWatched(w) || w.busy || !N.isActive()) return true;
  countActivations();
  const may = !byUser || closing.groups.length < closing.allowed && closing.seen !== closing.used;
  w.busy = true;
  let go;
  try { go = w.cancel(may); } finally { w.busy = false; }
  if (!go) { closing.used = N.activations(); return false; }
  closeWatched(w);
  return true;
}
register('closeRequest', () => {
  let done = false;
  for (const a of Object.values(attention)) if (a.next) { clearTimeout(a.next.timer); a.next = null; }
  for (const e of [...interested.keys()].reverse()) if (interested.has(e)) { done = true; loseInterest(e, false); }
  if (done) return true;
  countActivations();
  for (const w of [...closing.groups.at(-1) ?? []].reverse()) {
    if (w.enabled()) done = true;
    if (!askToClose(w, true)) break;
  }
  if (closing.allowed > 1) closing.allowed--;
  return done;
});
class CloseWatcher extends EventTarget {
  #w;
  constructor(options = undefined) {
    super();
    if (!N.isActive()) throw error('InvalidStateError', "Failed to construct 'CloseWatcher': The document is not fully active.");
    const { signal } = dictionary(options, 'CloseWatcherOptions');
    if (signal !== undefined && !(signal instanceof AbortSignal)) throw new TypeError("Failed to construct 'CloseWatcher': Failed to read the 'signal' property from 'CloseWatcherOptions': Failed to convert value to 'AbortSignal'.");
    this.#w = watchClose((may) => N.fire(this, 'cancel', false, may), () => N.fire(this, 'close'));
    if (signal?.aborted) this.destroy(); else if (signal) signalState(signal).steps.push(() => this.destroy());
  }
  requestClose() { askToClose(this.#w, false); }
  close() { closeWatched(this.#w); }
  destroy() { endWatch(this.#w); }
}
N.handlers(CloseWatcher.prototype, ['cancel', 'close']);
if (N.isPage()) expose('CloseWatcher', CloseWatcher);

