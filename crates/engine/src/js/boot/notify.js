(function (N, global, T) {
'use strict';
// Notes in the corner of the screen (https://notifications.spec.whatwg.org/).
// `T` has what the other parts share.
const { Object, TypeError, Map, WeakMap, Promise, EventTarget, Date, setTimeout, secret, SECRET, expose, extend, error, need, dictionary, call, sequence, usv, URL, captureSinks, newId, consent, askFor, baseURL, clone, isPage } = T;
const kept = new WeakMap(), shown = new Map(), data = (o) => { const d = kept.get(o); if (!d) throw new TypeError('Illegal invocation'); return d; };
const allowed = () => ({ granted: 'granted', denied: 'denied' })[global.isSecureContext ? consent.notifications : 'denied'] ?? 'default';
const link = (v) => { if (v === undefined) return ''; v = usv(v); return URL.parse(v, baseURL())?.href ?? ''; };

function options(title, o, what) {
  o = dictionary(o, 'NotificationOptions');
  const actions = o.actions === undefined ? [] : sequence(o.actions, 'actions').map((a) => {
    a = dictionary(a, 'NotificationAction');
    if (a.action === undefined || a.title === undefined) throw new TypeError(`${what}: Failed to read the '${a.action === undefined ? 'action' : 'title'}' property from 'NotificationAction': Required member is undefined.`);
    const r = { action: `${a.action}`, title: `${a.title}` };
    if (a.icon !== undefined) r.icon = link(a.icon);
    return Object.freeze(r);
  });
  const d = {
    title: `${title}`, actions: Object.freeze(actions), badge: link(o.badge), body: o.body === undefined ? '' : `${o.body}`, data: null, dir: 'auto', icon: link(o.icon), image: link(o.image), lang: o.lang === undefined ? '' : `${o.lang}`,
    renotify: !!o.renotify, requireInteraction: !!o.requireInteraction, silent: o.silent === undefined || o.silent === null ? null : !!o.silent, tag: o.tag === undefined ? '' : `${o.tag}`,
    timestamp: o.timestamp === undefined ? Date.now() : Math.trunc(+o.timestamp) || 0, vibrate: Object.freeze([]),
  };
  if (d.lang) { try { global.Intl.getCanonicalLocales(d.lang); if (/^x-/i.test(d.lang)) d.lang = ''; } catch { d.lang = ''; } }
  if (o.dir !== undefined) { d.dir = `${o.dir}`; if (!['auto', 'ltr', 'rtl'].includes(d.dir)) throw new TypeError(`${what}: Failed to read the 'dir' property from 'NotificationOptions': The provided value '${d.dir}' is not a valid enum value of type NotificationDirection.`); }
  if (o.vibrate !== undefined) d.vibrate = Object.freeze((typeof o.vibrate === 'object' ? [...o.vibrate] : [o.vibrate]).map((v) => v >>> 0));
  if (o.data !== undefined) d.data = clone(o.data);
  if (d.renotify && !d.tag) throw new TypeError(`${what}: Notifications which set the renotify flag must specify a non-empty tag.`);
  if (d.silent && o.vibrate !== undefined) throw new TypeError(`${what}: Silent notifications must not specify vibration patterns.`);
  return d;
}
const { Math } = T;
/** Puts a note up and calls `tell` with what becomes of it. */
function show(d, tell) {
  for (const [id, other] of shown) if (d.tag && other.tag === d.tag && other.lasting === d.lasting) N.unnotify(id);
  const id = d.id = newId();
  shown.set(id, d);
  captureSinks.set(id, () => {
    for (const what of N.notified(id)) {
      if (what === 2) { captureSinks.delete(id); shown.delete(id); d.id = 0; }
      tell(['show', 'click', 'close'][what]);
    }
  });
  N.notify(id, d.title, d.body);
}
class Notification extends EventTarget {
  constructor(title, o = undefined) {
    if (!arguments.length) throw new TypeError("Failed to construct 'Notification': 1 argument required, but only 0 present.");
    super();
    if (o === SECRET) { kept.set(this, title); return; }
    const what = "Failed to construct 'Notification'";
    if (global.ServiceWorkerGlobalScope) throw new TypeError(`${what}: Illegal constructor. Use ServiceWorkerRegistration.showNotification() instead.`);
    const d = options(title, o, what);
    if (d.actions.length) throw new TypeError(`${what}: Actions are only supported for persistent notifications shown using ServiceWorkerRegistration.showNotification().`);
    kept.set(this, d);
    setTimeout(() => {
      if (allowed() !== 'granted') { N.fire(this, 'error'); return; }
      if (d.shut) return;
      show(d, (type) => N.fire(this, type, false, type === 'click'));
    });
  }
  static get permission() { return allowed(); }
  static get maxActions() { return 2; }
  close() { const d = data(this); d.shut = true; if (d.id) N.unnotify(d.id); }
}
Object.defineProperty(Notification, 'length', { value: 1, configurable: true });
for (const k of ['title', 'dir', 'lang', 'body', 'tag', 'icon', 'badge', 'image', 'vibrate', 'timestamp', 'renotify', 'silent', 'requireInteraction', 'data', 'actions'])
  extend(Notification.prototype, { get [k]() { return data(this)[k]; } });
if (isPage) extend(Notification, { async requestPermission(callback = undefined) {
  if (callback !== undefined && typeof callback !== 'function') throw new TypeError("Failed to execute 'requestPermission' on 'Notification': parameter 1 is not of type 'Function'.");
  if (allowed() === 'default' && global.parent === global && !await askFor(['notifications'], 'wants to show you notifications')) consent.notifications = 'denied';
  const p = allowed();
  if (callback) call(callback, undefined, p);
  return p;
} });
if (isPage) Object.defineProperty(Notification.requestPermission, 'length', { value: 0, configurable: true });
N.handlers(Notification.prototype, ['click', 'show', 'error', 'close']);
expose('Notification', Notification);

return {
  /** Notes that belong to a service worker. */
  async showFor(scope, title, o, active) {
    const d = options(title, o, "Failed to execute 'showNotification' on 'ServiceWorkerRegistration'");
    if (!active) throw new TypeError("Failed to execute 'showNotification' on 'ServiceWorkerRegistration': No active registration available on the ServiceWorkerRegistration.");
    if (allowed() !== 'granted') throw new TypeError("Failed to execute 'showNotification' on 'ServiceWorkerRegistration': No notification permission has been granted for this origin.");
    d.lasting = scope;
    await new Promise((ok) => show(d, (type) => { if (type === 'show') ok(); }));
  },
  async listFor(scope, filter) {
    const { tag = '' } = dictionary(filter, 'GetNotificationOptions');
    return [...shown.values()].filter((d) => d.lasting === scope && (`${tag}` === '' || d.tag === `${tag}`)).sort((a, b) => a.timestamp - b.timestamp).map((d) => new Notification(d, SECRET));
  },
};
})
