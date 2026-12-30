
// ---- dialogs and popovers ------------------------------------------------

const popup = new WeakMap(), modals = [], autos = [], hints = [], dialogs = [];
let pressed = null, pressedDialog = null;
const settledDetails = new WeakSet();
/** What is known of a dialog or popover. */
const popupOf = (e) => { let s = popup.get(e); if (!s) popup.set(e, s = { value: '', back: null, invoker: null, mode: null, busy: false, task: null, asking: false, popped: null }); return s; };
const isShown = (e) => N.layer(e) === 1;
const isModal = (e) => N.layer(e) === 2;
const drop = (list, e) => { const i = list.indexOf(e); if (i >= 0) list.splice(i, 1); };
const flatParent = (n) => N.flatParent(n);
const holds = (e, n) => { for (let m = n; m; m = m.parentNode ?? m.host) if (m === e) return true; for (; n; n = flatParent(n)) if (n === e) return true; return false; };
const focusedNow = () => { let e = N.activeElement(); for (let s; e && (s = N.shadowOf(e)) && s.activeElement;) e = s.activeElement; return e === document.body ? null : e; };
const popoverError = (name, m) => error(name, `Failed to execute on 'HTMLElement': ${m}`);
const isActive = (e) => !!e.ownerDocument.defaultView;

/** Dialogs and popovers each tell once what became of them. */
const toggled = (e, oldState, newState, source = null, which = 'task') => {
  const s = popupOf(e);
  if (s[which]) { clearTimeout(s[which].id); oldState = s[which].oldState; }
  const id = setTimeout(() => { s[which] = null; N.fire(e, new global.ToggleEvent('toggle', { oldState, newState, source })); }, 0);
  s[which] = { id, oldState };
};
const beforeToggle = (e, oldState, newState, source = null) => N.fire(e, new global.ToggleEvent('beforetoggle', { oldState, newState, source, cancelable: newState === 'open' }));

const canFocus = (n) => N.wantsFocus(n) && !N.shadowOf(n)?.delegatesFocus;
function autofocusDelegate(where) {
  for (const n of where.querySelectorAll('[autofocus]')) {
    const to = canFocus(n) ? n : focusDelegate(n);
    if (to) return to;
  }
  return null;
}
function focusDelegate(e) {
  const shadow = N.shadowOf(e);
  if (shadow && !shadow.delegatesFocus) return null;
  const where = shadow ?? e, first = autofocusDelegate(where);
  if (first) return first;
  for (const n of where.querySelectorAll('*')) {
    const to = canFocus(n) && (!isTag(e, 'dialog') || n.tabIndex >= 0) ? n : focusDelegate(n);
    if (to) return to;
  }
  return null;
}
function focusDialog(d) {
  const to = (d.hasAttribute('autofocus') ? d : null) ?? focusDelegate(d) ?? d;
  N.focusOn(to);
}
function focusPopover(e) {
  if (isTag(e, 'dialog')) return focusDialog(e);
  const to = e.hasAttribute('autofocus') ? (canFocus(e) ? e : focusDelegate(e)) : autofocusDelegate(e);
  if (to) N.focusOn(to);
}

/** Whether a popover can be shown or hidden now. */
function mayToggle(e, shown, loud) {
  if (e.popover === null) { if (loud) throw popoverError('NotSupportedError', "Not supported on elements that do not have a valid value for the 'popover' attribute."); return false; }
  if (isShown(e) !== shown) return false;
  const bad = !e.isConnected ? 'Invalid on disconnected popover elements.' : !shown && !isActive(e) ? 'Invalid for popovers within documents that are not fully active.'
    : isTag(e, 'dialog') && isModal(e) ? 'The dialog is already open as modal, and therefore cannot be opened as a popover.' : null;
  if (bad && loud) throw popoverError('InvalidStateError', bad);
  return !bad;
}
const openAround = (n) => { for (; n; n = flatParent(n)) if (n instanceof HTMLElement && (autos.includes(n) || hints.includes(n))) return n; return null; };
const invokedAround = (n) => {
  for (; n; n = flatParent(n)) {
    const p = N.aimed(n.popoverTargetElement) ?? (n.commandForElement && n.command?.endsWith('-popover') ? n.commandForElement : null);
    if (p && (autos.includes(p) || hints.includes(p)) && !n.disabled) return p;
  }
  return null;
};
const heightOf = (p) => hints.includes(p) ? autos.length + hints.indexOf(p) : autos.indexOf(p);
const clickedPopover = (n) => { const a = openAround(n), b = invokedAround(n); return heightOf(a) > heightOf(b) ? a : b ?? a; };
/** The topmost popover in a list that a new one belongs to. */
function popoverAncestor(e, list, source) {
  let best = null;
  const check = (n) => {
    for (let p; (p = n && openAround(n)); n = flatParent(p)) if (p !== e && list.includes(p)) {
      if (!best || list.indexOf(p) > list.indexOf(best)) best = p;
      return;
    }
  };
  check(flatParent(e));
  if (source) check(source);
  return best;
}
function closeList(list, focus, loud) { while (list.length) { const p = list.at(-1); hidePopover(p, focus, loud, false); drop(list, p); } }
function closeAbove(end, list, focus, loud) {
  let again;
  do {
    const next = list[list.indexOf(end) + 1];
    if (!next) return;
    while (list.includes(next) && isShown(next)) { const p = list.at(-1); hidePopover(p, focus, loud, false); drop(list, p); }
    again = list.includes(end) && list.at(-1) !== end;
    if (again) loud = false;
  } while (again);
}
/** Hides every popover that is not below another; all without one. */
function closePopovers(end, focus, loud) {
  if (hints.includes(end)) return closeAbove(end, hints, focus, loud);
  closeList(hints, focus, loud);
  if (!end) return closeList(autos, focus, loud);
  if (autos.includes(end)) closeAbove(end, autos, focus, loud);
}
function openPopover(e, loud, source = null) {
  if (!mayToggle(e, false, loud)) return;
  const s = popupOf(e), nested = s.busy, page = e.ownerDocument;
  s.busy = true;
  try {
    if (!beforeToggle(e, 'closed', 'open', source)) return;
    const still = () => { if (e.ownerDocument !== page) { if (loud) throw popoverError('InvalidStateError', 'Invalid when the document changes while showing the popover.'); return false; } return mayToggle(e, false, loud); };
    if (!still()) return;
    let restore = false;
    const type = e.popover;
    if (type !== 'manual') {
      let list = hints;
      const hint = popoverAncestor(e, hints, source);
      if (hint) closePopovers(hint, false, !nested);
      else if (type === 'hint') { closeList(hints, false, !nested); s.base = popoverAncestor(e, autos, source); }
      else { list = autos; closePopovers(popoverAncestor(e, autos, source), false, !nested); }
      if (e.popover !== type) { if (loud) throw popoverError('InvalidStateError', 'The value of the popover attribute was changed while hiding the popover.'); return; }
      if (!still()) return;
      restore = !autos.length && !hints.length;
      list.push(e);
    }
    s.mode = type;
    if (type !== 'manual') s.watch = watchClose(() => true, () => hidePopover(e, true, true, false));
    s.back = null;
    s.invoker = source;
    const focused = focusedNow();
    N.setLayer(e, 1, source);
    focusPopover(e);
    if (restore && e.popover !== null) s.back = focused;
    toggled(e, 'closed', 'open', source, 'popped');
  } finally { if (!nested) s.busy = false; }
}
function hidePopover(e, focus, loud, strict, source = null) {
  if (!mayToggle(e, true, strict)) return;
  const s = popupOf(e), nested = s.busy;
  s.busy = true;
  try {
    if (nested) loud = false;
    if (s.mode !== 'manual') {
      // Hints that belong to it go with it, and others stay.
      const at = autos.indexOf(e), base = hints.length ? autos.indexOf(popupOf(hints[0]).base) : -1;
      if (at >= 0) { if (base >= at) closeList(hints, focus, loud); closeAbove(e, autos, focus, loud); } else closePopovers(e, focus, loud);
      if (!mayToggle(e, true, strict)) return;
    }
    if (loud) {
      beforeToggle(e, 'open', 'closed', source);
      if (autos.includes(e) && autos.at(-1) !== e) closePopovers(e, focus, false);
      if (!mayToggle(e, true, strict)) return;
    }
    s.invoker = null;
    if (s.watch) { endWatch(s.watch); s.watch = null; }
    drop(autos, e); drop(hints, e);
    N.setLayer(e, 0);
    if (loud) toggled(e, 'open', 'closed', source, 'popped');
    const back = s.back;
    s.back = null;
    if (back && focus && holds(e, focusedNow())) { returning = true; try { back.focus({ preventScroll: true }); } finally { returning = false; } }
    if (interested.size) hiddenPopover(e, s.mode);
  } finally { if (!nested) s.busy = false; }
}
/** The options of a customizable select, which are in a popover of the engine. */
register('openPicker', (p) => { openPopover(p, false, null); pressed = null; });
register('closePicker', (p) => { if (isShown(p)) hidePopover(p, false, true, false); });
/** A popover or modal dialog has left the page, or a popover has another type. */
register('leftLayer', (e, gone) => {
  const s = popupOf(e);
  if (gone && full.includes(e)) return leftFullscreen(e);
  if (!gone) {
    if (isShown(e) && e.popover !== s.mode) hidePopover(e, true, true, false);
    return;
  }
  drop(modals, e);
  for (const list of [hints, autos]) if (list.includes(e)) {
    if (list === autos) closeList(hints, false, false);
    const above = list.splice(list.indexOf(e)).slice(1);
    for (const p of above.reverse()) if (isShown(p)) hidePopover(p, false, false, false);
  }
  s.invoker = s.back = null;
  if (s.watch) { endWatch(s.watch); s.watch = null; }
  if (interested.size) hiddenPopover(e, null);
});

const dialogError = (f, m) => error('InvalidStateError', `Failed to execute '${f}' on 'HTMLDialogElement': ${m}`);
const closedBy = (d) => { const v = d.getAttribute('closedby')?.toLowerCase(); return v === 'any' || v === 'closerequest' || v === 'none' ? v : modals.includes(d) ? 'closerequest' : 'none'; };
function openDialog(d, modal, source = null) {
  const name = modal ? 'showModal' : 'show', s = popupOf(d);
  if (d.open) {
    if (modals.includes(d) === modal) return;
    throw dialogError(name, modal ? "The element already has an 'open' attribute, and therefore cannot be opened modally." : 'The dialog is already open as modal, and therefore cannot be opened as non-modal.');
  }
  if (modal) {
    if (!isActive(d)) throw dialogError(name, 'Invalid for dialogs within documents that are not fully active.');
    if (!d.isConnected) throw dialogError(name, 'The element is not in a Document.');
    if (isShown(d)) throw dialogError(name, 'The dialog is already open as a Popover, and therefore cannot be opened modally.');
  }
  if (!beforeToggle(d, 'closed', 'open', source) || d.open) return;
  if (modal && (!d.isConnected || isShown(d))) return;
  toggled(d, 'closed', 'open', source);
  s.back = focusedNow();
  s.modal = modal;
  if (modal) { N.setLayer(d, 2); modals.push(d); }
  d.setAttribute('open', '');
  drop(dialogs, d); dialogs.push(d);
  if (s.watch) endWatch(s.watch);
  s.watch = watchClose((may) => N.fire(d, 'cancel', false, may), () => { const v = s.request; s.request = undefined; closeDialog(d, v); }, () => closedBy(d) !== 'none' && d.open && d.isConnected);
  if (!d.isConnected) return;
  closePopovers(popoverAncestor(d, autos, null), false, true);
  focusDialog(d);
}
function closeDialog(d, value, source = null) {
  if (!d.open) return;
  const s = popupOf(d);
  beforeToggle(d, 'open', 'closed', source);
  if (!d.open) return;
  toggled(d, 'open', 'closed', source);
  const modal = modals.includes(d), inside = holds(d, focusedNow());
  d.removeAttribute('open');
  if (modal) { drop(modals, d); N.setLayer(d, 0); }
  drop(dialogs, d);
  if (s.watch) { endWatch(s.watch); s.watch = null; }
  if (value !== undefined) s.value = `${value}`;
  const back = s.back;
  s.back = null;
  if (inside || modal) {
    if (back?.isConnected) back.focus({ preventScroll: true }); else if (inside) N.setFocus(null);
  }
  setTimeout(() => N.fire(d, 'close'), 0);
}
function requestClose(d, value, source = null) {
  if (!d.open || !d.isConnected) return;
  const s = popupOf(d);
  if (s.asking) return;
  if (s.watch && isWatched(s.watch) && !source) { s.request = value; askToClose(s.watch, false); return; }
  s.asking = true;
  try { if (N.fire(d, 'cancel', false, true)) closeDialog(d, value, source); } finally { s.asking = false; }
}
fill(cls('HTMLDialogElement'), {
  get returnValue() { return popupOf(this).value; }, set returnValue(v) { popupOf(this).value = `${v}`; },
  show() { openDialog(this, false); },
  showModal() { openDialog(this, true); },
  close(value = undefined) { closeDialog(this, value); },
  requestClose(value = undefined) { requestClose(this, value); },
  get closedBy() { return closedBy(this); }, set closedBy(v) { this.setAttribute('closedby', v); },
});
register('closeDialog', (form, submitter) => {
  const d = form.closest('dialog');
  if (d?.open) closeDialog(d, submitter?.hasAttribute('value') ? submitter.getAttribute('value') : undefined, submitter ?? null);
});
/** The `open` attribute of a `<details>` has come or gone. */
register('detailsChanged', (d, fresh) => {
  settledDetails.add(d);
  if (fresh) {
    if (!d.open) return;
    if (!popup.has(d)) toggled(d, 'closed', 'open');
    const name = d.getAttribute('name');
    if (name && [...d.getRootNode().querySelectorAll('details[open][name]')].some((o) => o !== d && settledDetails.has(o) && o.getAttribute('name') === name)) d.open = false;
    return;
  }
  toggled(d, d.open ? 'closed' : 'open', d.open ? 'open' : 'closed');
  const name = d.getAttribute('name');
  if (d.open && name) for (const o of d.getRootNode().querySelectorAll('details[open][name]')) if (o !== d && o.getAttribute('name') === name) o.open = false;
});

const sourceOf = (o, f) => {
  const v = o === null || typeof o !== 'object' && typeof o !== 'function' ? undefined : o.source;
  if (v !== undefined && !(v instanceof HTMLElement)) throw new TypeError(`Failed to execute '${f}' on 'HTMLElement': Failed to read the 'source' property from 'ShowPopoverOptions': Failed to convert value to 'HTMLElement'.`);
  return v ?? null;
};
for (const k of ['popover']) delete HTMLElement.prototype[k];
fill(HTMLElement, {
  get popover() { const v = this.getAttribute('popover')?.toLowerCase(); return v === undefined ? null : v === '' || v === 'auto' ? 'auto' : v === 'hint' ? 'hint' : 'manual'; },
  set popover(v) { if (v === null || v === undefined) this.removeAttribute('popover'); else this.setAttribute('popover', v); },
  showPopover(options = {}) {
    const source = sourceOf(options, 'showPopover');
    openPopover(this, true, source);
  },
  hidePopover() { hidePopover(this, true, true, true); },
  togglePopover(options = {}) {
    const force = options !== null && typeof options === 'object' ? options.force : options, source = sourceOf(options, 'togglePopover');
    if (isShown(this) && (force === undefined || !force)) hidePopover(this, true, true, true);
    else if (!isShown(this) && (force === undefined || force)) openPopover(this, true, source);
    else mayToggle(this, isShown(this), true);
    return isShown(this);
  },
});
const targetOf = (b, name) => { const id = b.getAttribute(name); return id ? b.getRootNode().querySelector(`#${CSS.escape(id)}`) : null; };
const namedBy = new WeakMap();
/** An attribute that holds an element, or the ID of one. */
const refer = (b, name, v) => {
  if (v === null || v === undefined) { namedBy.get(b)?.delete(name); b.removeAttribute(name); return; }
  if (!(v instanceof Element)) throw new TypeError("Failed to convert value to 'Element'.");
  b.setAttribute(name, '');
  if (!namedBy.has(b)) namedBy.set(b, new Map());
  namedBy.get(b).set(name, v);
};
const referred = (b, name) => {
  const v = namedBy.get(b)?.get(name);
  if (v && b.getAttribute(name) === '') return holdsDeeply(v.getRootNode(), b) ? v : null;
  return targetOf(b, name);
};
for (const n of ['HTMLButtonElement', 'HTMLInputElement']) fill(cls(n), {
  get popoverTargetElement() { return referred(this, 'popovertarget'); }, set popoverTargetElement(e) { refer(this, 'popovertarget', e); },
  get popoverTargetAction() { const a = this.getAttribute('popovertargetaction')?.toLowerCase(); return a === 'show' || a === 'hide' ? a : 'toggle'; }, set popoverTargetAction(v) { this.setAttribute('popovertargetaction', v); },
});
const PRESSES = ['show-modal', 'close', 'request-close', 'show-popover', 'toggle-popover', 'hide-popover'];
fill(cls('HTMLButtonElement'), {
  get commandForElement() { return referred(this, 'commandfor'); }, set commandForElement(e) { refer(this, 'commandfor', e); },
  get command() { const c = this.getAttribute('command') ?? '', l = c.toLowerCase(); return PRESSES.includes(l) ? l : c.startsWith('--') ? c : ''; }, set command(v) { this.setAttribute('command', v); },
});
register('pressedButton', (b, clicked) => {
  if ((b.hasAttribute('command') || b.hasAttribute('commandfor')) && b.form && !/^(button|submit|reset)$/i.test(b.getAttribute('type') ?? '')) return;
  const t = N.aimed(b.commandForElement);
  if (t) {
    const c = b.command;
    if (!c) return;
    const html = t.namespaceURI === 'http://www.w3.org/1999/xhtml';
    if (!c.startsWith('--') && !(html && (c.endsWith('-popover') ? t instanceof HTMLElement : isTag(t, 'dialog')))) return;
    if (!N.fire(t, new CommandEvent('command', { cancelable: true, composed: true, command: c, source: b })) || !t.isConnected || c.startsWith('--')) return;
    const value = b.hasAttribute('value') ? b.value : undefined;
    if (isTag(t, 'dialog') && t.isConnected) {
      if (c === 'show-modal') { if (!t.open) openDialog(t, true, b); return; }
      if (c === 'close') return closeDialog(t, value, b);
      if (c === 'request-close') return requestClose(t, value, b);
    }
    if (t.popover === null) return;
    if (c !== 'show-popover' && isShown(t) && c !== 'close') hidePopover(t, true, true, false, b);
    else if (c !== 'hide-popover' && !isShown(t)) openPopover(t, false, b);
    return;
  }
  const p = N.aimed(b.popoverTargetElement), a = b.popoverTargetAction;
  if (!p || p.popover === null) return;
  // Clicks in a popover that is in its own button are for what is in it.
  if (clicked && holds(b, p) && holds(p, clicked)) return;
  if (isShown(p)) { if (a !== 'show') hidePopover(p, true, true, false, b); } else if (a !== 'hide') openPopover(p, false, b);
});
const dialogAt = (e) => {
  const path = e.composedPath(), d = path.find((n) => isTag(n, 'dialog') && n.open && dialogs.includes(n));
  if (!d || path[0] !== d) return d ?? null;
  const r = d.getBoundingClientRect(), inside = e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom;
  return inside ? d : null;
};
document.addEventListener('pointerdown', (e) => {
  if (!e.isTrusted) return;
  pressed = autos.length || hints.length ? { on: clickedPopover(e.composedPath()[0]) } : null;
  pressedDialog = dialogs.length ? { on: dialogAt(e) } : null;
}, { capture: true });
document.addEventListener('pointerup', (e) => {
  if (!e.isTrusted) return;
  const was = pressed, dialog = pressedDialog;
  pressed = pressedDialog = null;
  if (was) {
    const on = clickedPopover(e.composedPath()[0]);
    if (on === was.on) closePopovers(on, false, true);
  }
  for (let i = dialogs.length; i--;) if (!dialogs[i].isConnected || !dialogs[i].open) dialogs.splice(i, 1);
  if (dialog && dialogs.length) {
    const on = dialogAt(e), top = dialogs.at(-1);
    if (on === dialog.on && on !== top && closedBy(top) === 'any') requestClose(top);
  }
}, { capture: true });

// ---- fullscreen ----------------------------------------------------------

/** The elements of this document that fill the screen, the visible one last. */
const full = [];
function fullscreenIn(root) {
  let e = full.at(-1);
  if (!e || root.nodeType === 9 && !isPage(root)) return null;
  for (let r; e && (r = e.getRootNode()) !== root; e = r.host ?? null);
  return e;
}
const fullscreenEvent = (e, type) => { N.fire(e && e.isConnected && e.ownerDocument === document ? e : document, new global.Event(type, { bubbles: true, composed: true })); };
const mayFill = (e) => e.isConnected && e.ownerDocument === document && N.mayFullscreen() && !isShown(e)
  && (e.namespaceURI === 'http://www.w3.org/1999/xhtml' ? !isTag(e, 'dialog') : e.namespaceURI === 'http://www.w3.org/2000/svg' ? e.localName === 'svg' : e.namespaceURI === 'http://www.w3.org/1998/Math/MathML' && e.localName === 'math');
function enterFullscreen(e) {
  N.may('fullscreen');
  return new Promise((ok, no) => {
    const failed = !mayFill(e) || N.activation() !== 2;
    if (!failed) { N.useActivation(); N.fullscreen(true); }
    N.beforeFrame(() => {
      if (failed || !mayFill(e)) {
        no(new TypeError('fullscreen error'));
        if (!failed && !full.length) N.fullscreen(false);
        return Promise.resolve().then(() => {}).then(() => fullscreenEvent(e, 'fullscreenerror'));
      }
      fillScreen(e);
      ok();
    });
  });
}
function fillScreen(e) {
  if (e !== full.at(-1)) {
    closePopovers(popoverAncestor(e, autos, null), false, true);
    N.setLayer(e, 3);
    drop(full, e); full.push(e);
    N.aroundFrame('fillScreen');
    fullscreenEvent(e, 'fullscreenchange');
  } else N.aroundFrame('fillScreen');
}
register('fillScreen', fillScreen);
/** Takes the topmost element back, and if it was the last one, the frame. */
function leaveScreen() {
  const e = full.pop();
  N.setLayer(e, 0);
  outerScreen();
  fullscreenEvent(e, 'fullscreenchange');
}
const outerScreen = () => { if (!full.length && !N.aroundFrame('leaveScreen')) N.fullscreen(false); };
register('leaveScreen', (frame) => { if (full.at(-1) === frame) leaveScreen(); });
function clearScreen() {
  if (!full.length) return;
  const e = full.at(-1);
  for (const x of full.splice(0)) N.setLayer(x, 0);
  fullscreenEvent(e, 'fullscreenchange');
}
register('clearScreen', clearScreen);
/** The user wants the rest of the screen back. */
register('endFullscreen', () => { N.insideFrames('clearScreen'); clearScreen(); N.fullscreen(false); });
function exitFullscreen() {
  if (!full.length || !N.mayFullscreen()) return Promise.reject(new TypeError('Document not active'));
  return new Promise((ok) => {
    N.beforeFrame(() => {
      if (full.length) { N.insideFrames('clearScreen'); leaveScreen(); }
      ok();
    });
  });
}
function leftFullscreen(e) {
  const top = e === full.at(-1);
  drop(full, e);
  if (!top) return;
  N.insideFrames('clearScreen');
  outerScreen();
  N.beforeFrame(() => fullscreenEvent(null, 'fullscreenchange'));
}
