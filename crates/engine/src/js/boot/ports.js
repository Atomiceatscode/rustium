(function (N, global, T) {
'use strict';
// Devices that are plugged in, how busy the computer is, and what service
// workers are told of. There is no way to reach USB, HID and serial devices
// yet: pages learn that the user has picked none.
const { Object, Reflect, Map, Set, WeakMap, TypeError, RangeError, Promise, Array, String, Number, Math, JSON, DataView, ArrayBuffer, Uint8Array, setTimeout, clearTimeout, queueMicrotask,
  SECRET, error, need, dictionary, call, sequence, usv, isView, viewBytes, consent, askFor, single, isPage, origin, HREF, Event, EventTarget, atob, isA } = T;
/** Insecure pages have only these. */
const OPEN = 'PushManager PushSubscription PushSubscriptionOptions SyncManager PeriodicSyncManager BackgroundFetchManager BackgroundFetchRecord BackgroundFetchRegistration'.split(' '), before = new Set(Object.getOwnPropertyNames(global));
const { read, REQUIRED, str, flag, uint, among, dbl, event, shapes } = T.makers();
const out = {}, callable = (f) => typeof f === 'function', frozen = (l) => Object.freeze([...l]);
const active = () => N.isActive();
const allowed = (feature, how) => { if (!N.allows(feature)) throw error('SecurityError', `${how}: Access to the feature "${feature}" is disallowed by permissions policy.`); };
const gesture = (how) => { if (N.activation() < 2) throw error('SecurityError', `${how}: Must be handling a user gesture to show a permission request.`); };
/** Something that the constructor of an event needs. */
const of = (make, name) => (v) => { if (!make().is(v)) throw new TypeError(`Failed to convert value to '${name}'.`); return v; };
const number = (max, name) => (v) => { v = Number(v); if (v !== v || Math.abs(v) === Infinity || Math.trunc(v) < 0 || Math.trunc(v) > max) throw new TypeError(`Failed to read the '${name}' property: Value is outside the range.`); return Math.trunc(v); };
const short = (name) => number(65535, name), byte = (name) => number(255, name);

// ---- USB (https://wicg.github.io/webusb/) --------------------------------

const STATUS = among(['ok', 'stall', 'babble'], 'USBTransferStatus');
const view = (v) => { if (v === undefined || v === null) return null; if (!(v instanceof DataView)) throw new TypeError("Failed to convert value to 'DataView'."); return v; };
const nothing = () => { throw error('NotFoundError', 'The device was disconnected.'); };
const packets = (make) => (l) => frozen(sequence(l).map((p) => { if (!make().is(p)) throw new TypeError('Failed to convert value to a packet.'); return p; }));
const deviceMethods = (names) => Object.fromEntries(names.split(' ').map((n) => [n, nothing]));
/** What is asked for in a list of filters: at least one member of each, and
 * what depends on another needs that one. */
function filters(v, what, members, needs, how) {
  return sequence(v).map((f) => {
    const d = read(f, what, members);
    for (const [k, on] of needs) if (d[k] !== undefined && d[on] === undefined) throw new TypeError(`${how}: A filter containing a ${k} must also contain a ${on}.`);
    return d;
  });
}
const USB_FILTER = [['classCode', byte('classCode')], ['productId', short('productId')], ['protocolCode', byte('protocolCode')], ['serialNumber', str], ['subclassCode', byte('subclassCode')], ['vendorId', short('vendorId')]];
const missing = (list, value, what) => { const x = list.find(value); if (!x) throw new RangeError(`The ${what} provided is not supported by the device.`); return x; };
let made;
const usb = made = shapes(`
USB : EventTarget | onconnect! ondisconnect! getDevices{ requestDevice{1
USBDevice | usbVersionMajor usbVersionMinor usbVersionSubminor deviceClass deviceSubclass deviceProtocol vendorId productId deviceVersionMajor deviceVersionMinor deviceVersionSubminor manufacturerName productName serialNumber configuration configurations opened open{ close{ forget{ selectConfiguration{1 claimInterface{1 releaseInterface{1 selectAlternateInterface{2 controlTransferIn{2 controlTransferOut{1 clearHalt{2 transferIn{2 transferOut{2 isochronousTransferIn{2 isochronousTransferOut{3 reset{
USBConfiguration | new(2 configurationValue configurationName interfaces
USBInterface | new(2 interfaceNumber alternate alternates claimed
USBAlternateInterface | new(2 alternateSetting interfaceClass interfaceSubclass interfaceProtocol interfaceName endpoints
USBEndpoint | new(3 endpointNumber direction type packetSize
USBInTransferResult | new(1 data status
USBOutTransferResult | new(1 bytesWritten status
USBIsochronousInTransferPacket | new(1 data status
USBIsochronousInTransferResult | new(1 data packets
USBIsochronousOutTransferPacket | new(1 bytesWritten status
USBIsochronousOutTransferResult | new(1 packets
`, {
  USB: {
    async getDevices() { if (!active()) throw error('NotSupportedError', 'The implementation did not support the requested type of object or operation.'); allowed('usb', "Failed to execute 'getDevices' on 'USB'"); return []; },
    async requestDevice(s, options) {
      const how = "Failed to execute 'requestDevice' on 'USB'";
      if (!isPage) throw new TypeError('Illegal invocation');
      const o = read(options, 'USBDeviceRequestOptions', [['exclusionFilters', (v) => sequence(v), []], ['filters', (v) => sequence(v), REQUIRED]]);
      const needs = [['productId', 'vendorId'], ['subclassCode', 'classCode'], ['protocolCode', 'subclassCode']];
      if (!active()) throw error('NotSupportedError', 'The implementation did not support the requested type of object or operation.');
      allowed('usb', how);
      if (origin() === 'null' && global.parent === global) throw error('SecurityError', `${how}: Access to the WebUSB API is denied from contexts where the top-level document has an opaque origin.`);
      gesture(how);
      filters(o.filters, 'USBDeviceFilter', USB_FILTER, needs, how); filters(o.exclusionFilters, 'USBDeviceFilter', USB_FILTER, needs, how);
      throw error('NotFoundError', `${how}: No device selected.`);
    },
  },
  USBDevice: deviceMethods('open close forget selectConfiguration claimInterface releaseInterface selectAlternateInterface controlTransferIn controlTransferOut clearHalt transferIn transferOut isochronousTransferIn isochronousTransferOut reset'),
  USBConfiguration: { new(d, n) { const s = made.USBDevice.of(d); n = byte('value')(n); return missing(s.configurations, (c) => c.configurationValue === n, 'configuration value'); } },
  USBInterface: { new(c, n) { const s = made.USBConfiguration.of(c); n = byte('value')(n); return missing(s.interfaces, (i) => i.interfaceNumber === n, 'interface number'); } },
  USBAlternateInterface: { new(i, n) { const s = made.USBInterface.of(i); n = byte('value')(n); return missing(s.alternates, (a) => a.alternateSetting === n, 'alternate setting'); } },
  USBEndpoint: { new(a, n, d) { const s = made.USBAlternateInterface.of(a); n = byte('value')(n); d = among(['in', 'out'], 'USBDirection')(d); return missing(s.endpoints, (e) => e.endpointNumber === n && e.direction === d, 'endpoint'); } },
  USBInTransferResult: { new: (status, data) => ({ status: STATUS(status), data: view(data) }) },
  USBOutTransferResult: { new: (status, n = 0) => ({ status: STATUS(status), bytesWritten: uint(n) }) },
  USBIsochronousInTransferPacket: { new: (status, data) => ({ status: STATUS(status), data: view(data) }) },
  USBIsochronousInTransferResult: { new: (l, data) => ({ packets: packets(() => made.USBIsochronousInTransferPacket)(l), data: view(data) }) },
  USBIsochronousOutTransferPacket: { new: (status, n = 0) => ({ status: STATUS(status), bytesWritten: uint(n) }) },
  USBIsochronousOutTransferResult: { new: (l) => ({ packets: packets(() => made.USBIsochronousOutTransferPacket)(l) }) },
});
event('USBConnectionEvent', [['device', of(() => usb.USBDevice, 'USBDevice'), REQUIRED]]);
out.usb = single(usb.USB.cls, usb.USB());

// ---- HID (https://wicg.github.io/webhid/) --------------------------------

if (isPage || N.serviceSelf()[0] !== null) {
  const FILTER = [['productId', short('productId')], ['usage', short('usage')], ['usagePage', short('usagePage')], ['vendorId', uint]];
  const hid = shapes(`
HID : EventTarget | onconnect! ondisconnect! getDevices{ requestDevice{1
HIDDevice : EventTarget | oninputreport! opened vendorId productId productName collections open{ close{ forget{ sendReport{2 sendFeatureReport{2 receiveFeatureReport{1
`, {
    HID: {
      async getDevices() { if (!active()) throw error('NotSupportedError', 'Script context has shut down.'); allowed('hid', "Failed to execute 'getDevices' on 'HID'"); return []; },
      async requestDevice(s, options) {
        const how = "Failed to execute 'requestDevice' on 'HID'";
        if (!isPage) throw new TypeError('Illegal invocation');
        const o = read(options, 'HIDDeviceRequestOptions', [['exclusionFilters', (v) => sequence(v)], ['filters', (v) => sequence(v), REQUIRED]]);
        if (!active()) throw error('NotSupportedError', 'Script context has shut down.');
        allowed('hid', how); gesture(how);
        const needs = [['productId', 'vendorId'], ['usage', 'usagePage']];
        filters(o.filters, 'HIDDeviceFilter', FILTER, needs, how);
        if (o.exclusionFilters) { if (!o.exclusionFilters.length) throw new TypeError(`${how}: 'exclusionFilters', if present, must contain at least one filter.`); filters(o.exclusionFilters, 'HIDDeviceFilter', FILTER, needs, how); }
        return [];
      },
    },
    HIDDevice: deviceMethods('open close forget sendReport sendFeatureReport receiveFeatureReport'),
  });
  const device = ['device', of(() => hid.HIDDevice, 'HIDDevice'), REQUIRED];
  event('HIDConnectionEvent', [device]);
  event('HIDInputReportEvent', [['data', (v) => { if (!(v instanceof DataView)) throw new TypeError("Failed to convert value to 'DataView'."); return v; }, REQUIRED], device, ['reportId', byte('reportId'), REQUIRED]]);
  out.hid = single(hid.HID.cls, hid.HID());
}

// ---- serial ports (https://wicg.github.io/serial/) ------------------------

{
  const serial = shapes(`
Serial : EventTarget | onconnect! ondisconnect! getPorts{ requestPort{
SerialPort : EventTarget | onconnect! ondisconnect! connected readable writable getInfo( open{1 setSignals{ getSignals{ close{ forget{
`, {
    Serial: {
      async getPorts() { if (!active()) throw error('NotSupportedError', 'Script context has shut down.'); allowed('serial', "Failed to execute 'getPorts' on 'Serial'"); return []; },
      async requestPort(s, options = undefined) {
        const how = "Failed to execute 'requestPort' on 'Serial'", service = (v) => v;
        if (!isPage) throw new TypeError('Illegal invocation');
        const o = read(options, 'SerialPortRequestOptions', [['allowedBluetoothServiceClassIds', (v) => sequence(v), []], ['filters', (v) => sequence(v), []]]);
        if (!active()) throw error('NotSupportedError', 'Script context has shut down.');
        allowed('serial', how); gesture(how);
        for (const f of filters(o.filters, 'SerialPortFilter', [['bluetoothServiceClassId', service], ['usbProductId', short('usbProductId')], ['usbVendorId', short('usbVendorId')]], [], how)) {
          if (f.bluetoothServiceClassId !== undefined) { if (f.usbVendorId !== undefined || f.usbProductId !== undefined) throw new TypeError(`${how}: A filter cannot specify both bluetoothServiceClassId and usbVendorId or usbProductId.`); }
          else if (f.usbVendorId === undefined) throw new TypeError(f.usbProductId === undefined ? `${how}: A filter must provide a property to filter by.` : `${how}: A filter containing a usbProductId must also specify a usbVendorId.`);
        }
        throw error('NotFoundError', `${how}: No port selected by the user.`);
      },
    },
    SerialPort: deviceMethods('getInfo open setSignals getSignals close forget'),
  });
  out.serial = single(serial.Serial.cls, serial.Serial());
}

// ---- how busy it is (https://w3c.github.io/compute-pressure/) -------------

{
  const SOURCE = among(['cpu'], 'PressureSource'), states = new WeakMap();
  const SOURCES = Object.freeze(['cpu']);
  let pressure;
  /** Observers by the source that they look at, and what each was told last. */
  const looking = new Set();
  let timer = 0;
  const now = () => { const s = N.pretended('pressure:cpu'); if (s !== null) return JSON.parse(s); const l = N.load(); return { state: l < 0.6 ? 'nominal' : l < 0.75 ? 'fair' : l < 0.9 ? 'serious' : 'critical' }; };
  const look = () => {
    timer = 0;
    if (!looking.size || !active()) return;
    const { state } = now(), at = N.now();
    for (const s of looking) {
      const sources = s.own;
      if (!sources.on || !state || at < (sources.next ?? 0) || isPage && global.document.hidden) continue;
      if (sources.last === state) continue;
      sources.last = state; sources.next = at + Math.max(sources.interval, 0);
      s.records.push(pressure.PressureRecord({ source: 'cpu', state, time: at }));
      if (!s.told) { s.told = true; queueMicrotask(() => { s.told = false; if (s.records.length && active()) call(s.callback, s.self, s.records.splice(0), s.self); }); }
    }
    timer = setTimeout(look, 100);
  };
  const stop = (s) => { looking.delete(s); s.own.on = false; for (const no of s.waits.splice(0)) no(error('AbortError', "Failed to execute 'observe' on 'PressureObserver': Called unobserve or disconnect")); };
  pressure = shapes(`
PressureRecord | source state time toJSON(
PressureObserver | new(1 observe{1 unobserve(1 disconnect( takeRecords( .knownSources
`, {
    PressureRecord: { toJSON: (s) => ({ source: s.source, state: s.state, time: s.time }) },
    PressureObserver: {
      new(callback) { if (!callable(callback)) throw new TypeError("Failed to construct 'PressureObserver': parameter 1 is not of type 'Function'."); return { callback, records: [], own: { on: false }, waits: [] }; },
      born(o, s) { s.self = o; },
      knownSources: () => SOURCES,
      observe(s, source, options = undefined) {
        const how = "Failed to execute 'observe' on 'PressureObserver'";
        SOURCE(source);
        const { sampleInterval } = read(options, 'PressureObserverOptions', [['sampleInterval', number(4294967295, 'sampleInterval'), 0]]);
        if (!active()) throw error('NotSupportedError', `${how}: Execution context is detached.`);
        if (!N.allows('compute-pressure')) throw error('NotAllowedError', `${how}: Access to the feature "compute-pressure" is disallowed by permissions policy.`);
        s.own = { on: false, interval: sampleInterval, last: s.own.on ? s.own.last : undefined };
        return new Promise((yes, no) => {
          s.waits.push(no);
          const own = s.own;
          setTimeout(() => {
            if (!s.waits.includes(no)) return;
            s.waits.splice(s.waits.indexOf(no), 1);
            if (now().supported === false) return no(error('NotSupportedError', `${how}: The pressure source is not available.`));
            own.on = true; looking.add(s);
            timer ||= setTimeout(look, 20);
            yes();
          });
        });
      },
      unobserve(s, source) { SOURCE(source); stop(s); s.records.length = 0; },
      disconnect(s) { stop(s); s.records.length = 0; },
      takeRecords: (s) => s.records.splice(0),
    },
  });
}

// ---- what registrations of service workers have ----------------------------

const duties = { __proto__: null };
{
  const URLS64 = (s) => { s = s.replaceAll('-', '+').replaceAll('_', '/'); if (/=/.test(s) || !/^[A-Za-z0-9+/]*$/.test(s) || s.length % 4 === 1) throw 0; return Uint8Array.from(atob(s), (c) => c.charCodeAt(0)); };
  const needsWorker = (s, how, name = 'InvalidStateError') => { if (!s.registration.active) throw error(name, `${how}: No active registration available on the ServiceWorkerRegistration.`); };
  /** Whether 65 bytes are a point of P-256: y² = x³ - 3x + b. */
  const onCurve = (b) => {
    const n = (l) => T.BigInt(`0x${Array.from(l, (x) => x.toString(16).padStart(2, '0')).join('')}`), of = T.BigInt;
    const x = n(b.subarray(1, 33)), y = n(b.subarray(33)), p = of('0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff');
    return x < p && y < p && (y * y - (x * x * x - of(3) * x + of('0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b'))) % p === of(0);
  };
  const key = (how, v) => {
    if (v === null) return null;
    let b;
    if (typeof v === 'object' && (N.kind(v) === 'buffer' || isView(v))) b = new Uint8Array(viewBytes(v)).slice();
    else try { b = URLS64(`${v}`); } catch { throw error('InvalidCharacterError', `${how}: The provided applicationServerKey is not encoded as base64url without padding.`); }
    // An uncompressed point of P-256.
    if (b.length !== 65 || b[0] !== 4 || !onCurve(b)) throw error('InvalidAccessError', `${how}: The provided applicationServerKey is not valid.`);
    return b.buffer;
  };
  const pushOptions = [['applicationServerKey', (v) => v, null], ['userVisibleOnly', flag, false]], CODINGS = Object.freeze(['aes128gcm', 'aesgcm']);
  const tags = (s) => JSON.parse(N.serviceKept(s.id, 'sync') ?? '[]');
  const wanted = (s, list, how) => sequence(list, 'subscriptions').map((o) => {
    const d = read(o, 'CookieStoreGetOptions', [['name', usv], ['url', usv]]);
    const base = s.registration.scope, u = N.url(d.url ?? base, base);
    if (!u || !u[HREF].startsWith(base)) throw new TypeError(`${how}: URL is not within scope`);
    return { name: d.name, url: u[HREF] };
  });
  const subscribed = (s) => { const l = N.serviceKept(s.id, 'cookies'); return l === null ? [] : JSON.parse(l); };
  const keep = (s, l) => { N.serviceKept(s.id, 'cookies', JSON.stringify(l)); N.serviceCookies(s.id, l.flatMap((c) => [c.name ?? null, c.url])); };
  const same = (a, b) => a.name === b.name && a.url === b.url;
  const later = () => new Promise((f) => setTimeout(f));
  Object.assign(duties, shapes(`
PushManager | .supportedContentEncodings subscribe{ getSubscription{ permissionState{
PushSubscription | endpoint expirationTime options getKey(1 unsubscribe{ toJSON(
PushSubscriptionOptions | userVisibleOnly applicationServerKey
SyncManager | register{1 getTags{
PeriodicSyncManager | register{1 getTags{ unregister{1
BackgroundFetchManager | fetch{2 get{1 getIds{
BackgroundFetchRecord | request responseReady
BackgroundFetchRegistration : EventTarget | id uploadTotal uploaded downloadTotal downloaded result failureReason recordsAvailable onprogress! abort{ match{1 matchAll{
CookieStoreManager | subscribe{1 getSubscriptions{ unsubscribe{1
PaymentManager | userHint= enableDelegations{1
`, {
    PushManager: {
      supportedContentEncodings: () => CODINGS,
      async subscribe(s, options = undefined) {
        const how = "Failed to execute 'subscribe' on 'PushManager'", o = read(options, 'PushSubscriptionOptionsInit', pushOptions);
        needsWorker(s, 'Subscription failed', 'AbortError');
        const k = key(how, o.applicationServerKey);
        if (!k) throw error('AbortError', 'Registration failed - missing applicationServerKey, and gcm_sender_id not found in manifest');
        if (!o.userVisibleOnly) throw error('NotAllowedError', 'Registration failed - permission denied');
        if (consent.notifications === 'denied' || isPage && consent.notifications === 'prompt' && !await askFor(['notifications'], 'wants to show notifications')) throw error('NotAllowedError', 'Registration failed - permission denied');
        throw error('AbortError', 'Registration failed - push service not available');
      },
      async getSubscription() { return null; },
      async permissionState(s, options = undefined) { const o = read(options, 'PushSubscriptionOptionsInit', pushOptions); key("Failed to execute 'permissionState' on 'PushManager'", o.applicationServerKey); if (!o.userVisibleOnly) throw error('NotSupportedError', 'Push subscriptions that don\'t enable userVisibleOnly are not supported.'); return consent.notifications; },
    },
    PushSubscription: { getKey: () => null, unsubscribe: async () => false, toJSON: () => ({}) },
    SyncManager: {
      async register(s, tag) {
        const how = "Failed to execute 'register' on 'SyncManager'";
        tag = `${tag}`; needsWorker(s, how);
        if (consent['background-sync'] === 'denied') throw error('NotAllowedError', 'Permission denied.');
        const l = tags(s);
        if (!l.includes(tag)) N.serviceKept(s.id, 'sync', JSON.stringify([...l, tag]));
        N.serviceEvent(s.id, 'sync', tag);
        await later();
      },
      getTags: async (s) => tags(s),
    },
    PeriodicSyncManager: {
      async register(s, tag, options = undefined) {
        read(options, 'BackgroundSyncOptions', [['minInterval', (v) => Number(v), 0]]);
        needsWorker(s, "Failed to execute 'register' on 'PeriodicSyncManager'");
        // Only for sites that the user has installed.
        throw error('NotAllowedError', 'Permission denied.');
      },
      getTags: async () => [], unregister: async () => undefined,
    },
    BackgroundFetchManager: {
      async fetch(s, id, requests, options = undefined) {
        const how = "Failed to execute 'fetch' on 'BackgroundFetchManager'";
        const one = (r) => new global.Request(r), l = typeof requests === 'object' && requests !== null && callable(requests[T.Symbol.iterator]) ? [...requests].map(one) : [one(requests)];
        if (!s.registration.active) throw new TypeError(`${how}: No active registration available on the ServiceWorkerRegistration.`);
        if (!l.length) throw new TypeError(`${how}: At least one request must be given.`);
        if (l.some((r) => r.mode === 'no-cors')) throw new TypeError(`${how}: Requests must not be no-cors.`);
        if (`${id}` === '') throw new TypeError(`${how}: The provided id is invalid.`);
        read(options, 'BackgroundFetchOptions', [['downloadTotal', Number, 0], ['icons', (v) => sequence(v), []], ['title', str, '']]);
        throw error('NotAllowedError', 'This origin does not have permission to start a fetch.');
      },
      async get(s, id) { if (`${id}` === '') throw new TypeError("Failed to execute 'get' on 'BackgroundFetchManager': The provided id is invalid."); return undefined; },
      getIds: async () => [],
    },
    CookieStoreManager: {
      async subscribe(s, list) {
        const add = wanted(s, list, "Failed to execute 'subscribe' on 'CookieStoreManager'");
        needsWorker(s, "Failed to execute 'subscribe' on 'CookieStoreManager'");
        const l = subscribed(s);
        for (const c of add) if (!l.some((x) => same(x, c))) l.push(c);
        keep(s, l);
        await later();
      },
      async getSubscriptions(s) { await later(); return subscribed(s); },
      async unsubscribe(s, list) { const gone = wanted(s, list, "Failed to execute 'unsubscribe' on 'CookieStoreManager'"); keep(s, subscribed(s).filter((x) => !gone.some((c) => same(x, c)))); await later(); },
    },
    PaymentManager: { userHint: (s) => s.userHint ?? '', 'userHint=': (v) => `${v}`, enableDelegations: async () => true },
  }));
}
const kept = new WeakMap(), MANAGERS = { pushManager: 'PushManager', sync: 'SyncManager', periodicSync: 'PeriodicSyncManager', backgroundFetch: 'BackgroundFetchManager', cookies: 'CookieStoreManager', paymentManager: 'PaymentManager' };
/** The manager of a registration that has some name, always the same one. */
out.manager = (registration, id, name) => { let m = kept.get(registration); if (!m) kept.set(registration, m = {}); return m[name] ??= duties[MANAGERS[name]]({ registration, id }); };
if (!global.isSecureContext) for (const n of Object.getOwnPropertyNames(global)) if (!before.has(n) && !OPEN.includes(n)) delete global[n];
return out;
})
