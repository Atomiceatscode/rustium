(function (N, global, T) {
'use strict';
// What pages can offer to do with things around the computer: sensors,
// Bluetooth, MIDI, headsets, other screens, payments, sharing. Where there is
// nothing of the kind, or no way to reach it yet, pages learn just that.
const { Object, Reflect, Map, Set, WeakMap, TypeError, RangeError, Promise, Array, String, Number, Math, JSON, Date, Symbol, DataView, ArrayBuffer, Uint8Array, Float32Array, Float64Array, setTimeout, clearTimeout, queueMicrotask,
  SECRET, error, need, dictionary, call, sequence, usv, isView, consent, askFor, single, expose, extend, origin, HREF, PROTOCOL, Event, EventTarget, DOMException, AbortSignal, File, Blob, pairs, clipboard,
  captureSinks, newId, signalState, baseURL, isElement, screenStates, uuid, Element } = T;
/** Insecure pages have only these. */
const OPEN = 'NotRestoredReasonDetails NotRestoredReasons PerformanceTimingConfidence PerformanceSoftNavigation InteractionContentfulPaint Viewport DOMError MediaStreamEvent BeforeInstallPromptEvent BluetoothUUID LaunchQueue LaunchParams WindowControlsOverlay CrashReportContext Profiler CropTarget RestrictionTarget InstallResultEvent'.split(' '), before = new Set(Object.getOwnPropertyNames(global));
const { read, REQUIRED, str, flag, uint, int, among, dbl, flt, orNull, any, event, plain, shapes } = T.makers();
const out = {}, callable = (f) => typeof f === 'function', frozen = (l) => Object.freeze([...l]);
const fire = (target, e) => N.fire(target, e), active = () => N.isActive();
const allowed = (feature, how) => { if (!N.allows(feature)) throw error('SecurityError', `${how}: Access to the feature "${feature}" is disallowed by permissions policy.`); };
const signal = ['signal', (v) => { if (!(v instanceof AbortSignal)) throw new TypeError("Failed to convert value to 'AbortSignal'."); return v; }];
const later = (ms = 0) => new Promise((f) => setTimeout(f, ms));
const inert = (names, name = 'InvalidStateError') => Object.fromEntries(names.split(' ').map((n) => [n, () => { throw error(name, 'The object is in an invalid state.'); }]));
const made = (get, name) => (v) => { if (!get().is(v)) throw new TypeError(`Failed to convert value to '${name}'.`); return v; };

// ---- sensors (https://w3c.github.io/sensors/) -----------------------------

const ERROR = ['error', (v) => { if (!(v instanceof DOMException)) throw new TypeError("Failed to convert value to 'DOMException'."); return v; }, REQUIRED];
const SensorErrorEvent = event('SensorErrorEvent', [ERROR]);
{
  /** Each kind of sensor by its name, with the objects that use it and what it
   * told last. */
  const kinds = new Map();
  const source = (k) => { const t = N.pretended(`sensor:${k}`); return t === null ? null : JSON.parse(t); };
  const round = (v, step) => Math.round(v / step) * step, tenth = (v) => Number((Math.round(v * 10) / 10).toFixed(1));
  const xyz = (f) => (r) => ({ x: f(r.x), y: f(r.y), z: f(r.z) }), DEGREE = Math.PI / 180;
  const turned = (r) => {
    const half = (d) => [Math.sin(d * DEGREE / 2), Math.cos(d * DEGREE / 2)], [sz, cz] = half(r.alpha), [sx, cx] = half(r.beta), [sy, cy] = half(r.gamma);
    return { quaternion: [cz * sx * cy - sz * cx * sy, cz * cx * sy + sz * sx * cy, sz * cx * cy + cz * sx * sy, cz * cx * cy - sz * sx * sy] };
  };
  /** What it reads as seen from the screen, however that is turned. */
  const onScreen = (r) => {
    const a = global.screen.orientation.angle;
    if (r.quaternion) { const [x, y, z, w] = r.quaternion, s = Math.sin(-a * DEGREE / 2), c = Math.cos(-a * DEGREE / 2); return { quaternion: [x * c + y * s, y * c - x * s, z * c + w * s, w * c - z * s] }; }
    const { x, y, z } = r;
    return a === 90 ? { x: -y, y: x, z } : a === 180 ? { x: -x, y: -y, z } : a === 270 ? { x: y, y: -x, z } : r;
  };
  const rate = (k) => { const f = Math.max(0, ...[...k.users].map((s) => s.frequency)); if (k.rate !== f) { k.rate = f; if (f) N.pretend(`rate:${k.name}`, `${f}`); } return f; };
  const poll = (k) => {
    k.timer = 0;
    if (!k.users.size) return;
    const now = source(k.name);
    if (now?.reading && now.serial !== k.serial) { k.serial = now.serial; k.last = { ...k.convert(now.reading), timestamp: N.now() }; }
    if (!global.document.hidden && active()) for (const s of [...k.users]) if (s.activated && k.last && s.shown !== k.last) tell(s);
    k.timer = setTimeout(() => poll(k), 1000 / Math.max(k.rate, 1));
  };
  const take = (s) => { s.shown = s.kind.last; s.reading = s.screen ? { ...onScreen(s.shown), timestamp: s.shown.timestamp } : s.shown; };
  const tell = (s) => { take(s); fire(s.self, 'reading'); };
  const stop = (s) => {
    const k = s.kind;
    s.state = 'idle'; s.activated = false; s.reading = s.shown = null; s.run++;
    if (k.users.delete(s)) { rate(k); if (!k.users.size) { clearTimeout(k.timer); k.timer = 0; k.last = null; k.serial = undefined; } }
  };
  const fail = (s, name, why) => { stop(s); fire(s.self, new SensorErrorEvent('error', { error: error(name, why) })); };
  const start = (s) => {
    if (s.state !== 'idle') return;
    s.state = 'activating';
    const run = ++s.run, k = s.kind;
    setTimeout(() => {
      if (s.run !== run || !active()) return;
      if (s.needs.some((n) => consent[n] === 'denied')) return fail(s, 'NotAllowedError', 'Permissions to access sensor are not granted');
      const now = source(k.name);
      if (!now || now.connected === false) return fail(s, 'NotReadableError', 'Could not connect to a sensor');
      const most = Math.min(60, now.max ?? 60), least = Math.min(now.min ?? 0, most);
      s.frequency = Math.min(most, Math.max(least, s.wanted ?? most)) || most;
      s.state = 'activated'; s.activated = true;
      k.users.add(s); rate(k);
      if (k.last && !global.document.hidden) take(s);
      fire(s.self, 'activate');
      if (s.run !== run) return;
      if (k.last && !global.document.hidden) tell(s);
      k.timer ||= setTimeout(() => poll(k), 1000 / k.rate);
    });
  };
  const maker = (name, kind, needs, convert, spatial = true) => ({
    new(options = undefined) {
      const o = read(options, 'SensorOptions', [['frequency', dbl], ['referenceFrame', among(['device', 'screen'], 'LocalCoordinateSystem'), 'device']]);
      for (const n of needs) if (!N.allows(n)) throw error('SecurityError', `Failed to construct '${name}': Access to sensor features is disallowed by permissions policy`);
      let k = kinds.get(kind);
      if (!k) kinds.set(kind, k = { name: kind, users: new Set(), convert, timer: 0, last: null, rate: 0 });
      return { kind: k, needs, wanted: o.frequency, screen: o.referenceFrame === 'screen', state: 'idle', activated: false, reading: null, shown: null, run: 0 };
    },
    born(o, s) { s.self ??= o; },
  });
  const at = (n) => (s) => s.reading ? s.reading[n] : null, three = { x: at('x'), y: at('y'), z: at('z') };
  const motion = xyz(tenth), spin = xyz((v) => round(v, DEGREE / 10));
  shapes(`
Sensor : EventTarget | activated hasReading timestamp start( stop( onreading! onactivate! onerror!
Accelerometer : Sensor | new(0 x y z
GravitySensor : Accelerometer | new(0
LinearAccelerationSensor : Accelerometer | new(0
Gyroscope : Sensor | new(0 x y z
OrientationSensor : Sensor | quaternion populateMatrix(1
AbsoluteOrientationSensor : OrientationSensor | new(0
RelativeOrientationSensor : OrientationSensor | new(0
`, {
    Sensor: { hasReading: (s) => s.reading !== null, timestamp: at('timestamp'), start, stop },
    Accelerometer: { ...maker('Accelerometer', 'accelerometer', ['accelerometer'], motion), ...three },
    GravitySensor: maker('GravitySensor', 'gravity', ['accelerometer'], motion),
    LinearAccelerationSensor: maker('LinearAccelerationSensor', 'linear-acceleration', ['accelerometer'], motion),
    Gyroscope: { ...maker('Gyroscope', 'gyroscope', ['gyroscope'], spin), ...three },
    OrientationSensor: {
      quaternion: (s) => s.reading ? [...s.reading.quaternion] : null,
      populateMatrix(s, m) {
        const how = "Failed to execute 'populateMatrix' on 'OrientationSensor'", matrix = m instanceof global.DOMMatrix;
        if (!matrix && !(m instanceof Float32Array || m instanceof Float64Array) || !matrix && !(m.buffer instanceof ArrayBuffer)) throw new TypeError(`${how}: The provided value is not of type '(DOMMatrix or Float32Array or Float64Array)'.`);
        if (!matrix && m.length < 16) throw new TypeError(`${how}: Target buffer must have at least 16 elements.`);
        if (!s.reading) throw error('NotReadableError', `${how}: Sensor data is not available.`);
        const [x, y, z, w] = s.reading.quaternion;
        const l = [1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w), 0, 2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w), 0, 2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y), 0, 0, 0, 0, 1];
        l.forEach((v, i) => { if (matrix) m[`m${(i >> 2) + 1}${(i & 3) + 1}`] = v; else m[i] = v; });
      },
    },
    AbsoluteOrientationSensor: maker('AbsoluteOrientationSensor', 'absolute-orientation', ['accelerometer', 'gyroscope', 'magnetometer'], turned),
    RelativeOrientationSensor: maker('RelativeOrientationSensor', 'relative-orientation', ['accelerometer', 'gyroscope'], turned),
  });
}

// ---- Bluetooth (https://webbluetoothcg.github.io/web-bluetooth/) -----------

{
  const table = (s) => new Map(s.trim().split(/\s+/).map((x) => x.split('=')).map(([k, v]) => [k, parseInt(v, 16)]));
  const parseInt = T.parseInt;
  const SERVICES = table(`generic_access=1800 generic_attribute=1801 immediate_alert=1802 link_loss=1803 tx_power=1804 current_time=1805 reference_time_update=1806 next_dst_change=1807 glucose=1808 health_thermometer=1809 device_information=180a
heart_rate=180d phone_alert_status=180e battery_service=180f blood_pressure=1810 alert_notification=1811 human_interface_device=1812 scan_parameters=1813 running_speed_and_cadence=1814 automation_io=1815 cycling_speed_and_cadence=1816
cycling_power=1818 location_and_navigation=1819 environmental_sensing=181a body_composition=181b user_data=181c weight_scale=181d bond_management=181e continuous_glucose_monitoring=181f internet_protocol_support=1820 indoor_positioning=1821
pulse_oximeter=1822 http_proxy=1823 transport_discovery=1824 object_transfer=1825 fitness_machine=1826 mesh_provisioning=1827 mesh_proxy=1828 reconnection_configuration=1829`);
  const CHARACTERISTICS = table(`gap.device_name=2a00 gap.appearance=2a01 gap.peripheral_privacy_flag=2a02 gap.reconnection_address=2a03 gap.peripheral_preferred_connection_parameters=2a04 gatt.service_changed=2a05 alert_level=2a06 tx_power_level=2a07
date_time=2a08 day_of_week=2a09 day_date_time=2a0a exact_time_256=2a0c dst_offset=2a0d time_zone=2a0e local_time_information=2a0f time_with_dst=2a11 time_accuracy=2a12 time_source=2a13 reference_time_information=2a14 time_update_control_point=2a16
time_update_state=2a17 glucose_measurement=2a18 battery_level=2a19 temperature_measurement=2a1c temperature_type=2a1d intermediate_temperature=2a1e measurement_interval=2a21 boot_keyboard_input_report=2a22 system_id=2a23 model_number_string=2a24
serial_number_string=2a25 firmware_revision_string=2a26 hardware_revision_string=2a27 software_revision_string=2a28 manufacturer_name_string=2a29 ieee_11073-20601_regulatory_certification_data_list=2a2a current_time=2a2b magnetic_declination=2a2c
scan_refresh=2a31 boot_keyboard_output_report=2a32 boot_mouse_input_report=2a33 glucose_measurement_context=2a34 blood_pressure_measurement=2a35 intermediate_cuff_pressure=2a36 heart_rate_measurement=2a37 body_sensor_location=2a38
heart_rate_control_point=2a39 alert_status=2a3f ringer_control_point=2a40 ringer_setting=2a41 alert_category_id_bit_mask=2a42 alert_category_id=2a43 alert_notification_control_point=2a44 unread_alert_status=2a45 new_alert=2a46
supported_new_alert_category=2a47 supported_unread_alert_category=2a48 blood_pressure_feature=2a49 hid_information=2a4a report_map=2a4b hid_control_point=2a4c report=2a4d protocol_mode=2a4e scan_interval_window=2a4f pnp_id=2a50 glucose_feature=2a51
record_access_control_point=2a52 rsc_measurement=2a53 rsc_feature=2a54 sc_control_point=2a55 digital=2a56 analog=2a58 aggregate=2a5a csc_measurement=2a5b csc_feature=2a5c sensor_location=2a5d plx_spot_check_measurement=2a5e
plx_continuous_measurement=2a5f plx_features=2a60 cycling_power_measurement=2a63 cycling_power_vector=2a64 cycling_power_feature=2a65 cycling_power_control_point=2a66 location_and_speed=2a67 navigation=2a68 position_quality=2a69 ln_feature=2a6a
ln_control_point=2a6b elevation=2a6c pressure=2a6d temperature=2a6e humidity=2a6f true_wind_speed=2a70 true_wind_direction=2a71 apparent_wind_speed=2a72 apparent_wind_direction=2a73 gust_factor=2a74 pollen_concentration=2a75 uv_index=2a76
irradiance=2a77 rainfall=2a78 wind_chill=2a79 heat_index=2a7a dew_point=2a7b descriptor_value_changed=2a7d aerobic_heart_rate_lower_limit=2a7e aerobic_threshold=2a7f age=2a80 anaerobic_heart_rate_lower_limit=2a81
anaerobic_heart_rate_upper_limit=2a82 anaerobic_threshold=2a83 aerobic_heart_rate_upper_limit=2a84 date_of_birth=2a85 date_of_threshold_assessment=2a86 email_address=2a87 fat_burn_heart_rate_lower_limit=2a88 fat_burn_heart_rate_upper_limit=2a89
first_name=2a8a five_zone_heart_rate_limits=2a8b gender=2a8c heart_rate_max=2a8d height=2a8e hip_circumference=2a8f last_name=2a90 maximum_recommended_heart_rate=2a91 resting_heart_rate=2a92 sport_type_for_aerobic_and_anaerobic_thresholds=2a93
three_zone_heart_rate_limits=2a94 two_zone_heart_rate_limit=2a95 vo2_max=2a96 waist_circumference=2a97 weight=2a98 database_change_increment=2a99 user_index=2a9a body_composition_feature=2a9b body_composition_measurement=2a9c
weight_measurement=2a9d weight_scale_feature=2a9e user_control_point=2a9f`);
  const DESCRIPTORS = table(`gatt.characteristic_extended_properties=2900 gatt.characteristic_user_description=2901 gatt.client_characteristic_configuration=2902 gatt.server_characteristic_configuration=2903
gatt.characteristic_presentation_format=2904 gatt.characteristic_aggregate_format=2905 valid_range=2906 external_report_reference=2907 report_reference=2908 number_of_digitals=2909 value_trigger_setting=290a es_configuration=290b
es_measurement=290c es_trigger_setting=290d time_trigger_setting=290e`);
  const canonical = (n) => `${(n >>> 0).toString(16).padStart(8, '0')}-0000-1000-8000-00805f9b34fb`;
  const name = (list, what) => (s, v) => {
    const how = `Failed to execute 'get${what}' on 'BluetoothUUID'`;
    if (typeof v === 'number') return canonical(v);
    v = `${v}`;
    if (/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(v)) return v;
    if (list.has(v)) return canonical(list.get(v));
    if (/^0x[0-9a-f]{1,8}$/i.test(v) && !/[A-F]/.test(v)) return canonical(Number(v));
    throw new TypeError(`${how}: Invalid ${what} name: '${v}'. It must be a valid UUID alias (e.g. 0x1234), UUID (lowercase hex characters e.g. '00001234-0000-1000-8000-00805f9b34fb'), or recognized standard name from https://www.bluetooth.com/specifications/gatt/${what === 'Service' ? 'services' : what === 'Characteristic' ? 'characteristics' : 'descriptors'} e.g. '${what === 'Service' ? 'alert_notification' : what === 'Characteristic' ? 'aerobic_heart_rate_lower_limit' : 'gatt.characteristic_presentation_format'}'.`);
  };
  const service = (v) => name(SERVICES, 'Service')(null, v);
  const bad = (why) => new TypeError(`Failed to execute 'requestDevice' on 'Bluetooth': ${why}`);
  const maker = (list, bytes) => (l) => { l = sequence(l); if (!l.length) throw bad(`'${list}', if present, must be non-empty.`); return l; };
  const mask = (d) => { const o = read(d, 'BluetoothDataFilterInit', [['dataPrefix', any], ['mask', any]]), n = o.dataPrefix?.byteLength; if (n === 0) throw bad("'dataPrefix', if present, must be non-empty."); if (o.mask !== undefined && o.mask.byteLength !== n) throw bad("'mask' size must be equal to 'dataPrefix' size."); };
  const filter = (f, what) => {
    const d = read(f, 'BluetoothLEScanFilterInit', [['manufacturerData', maker('manufacturerData')], ['name', str], ['namePrefix', str], ['serviceData', maker('serviceData')], ['services', (v) => sequence(v)]]);
    if (!Object.keys(d).length) throw bad(`A filter must restrict the devices in some way.`);
    const long = (s) => T.encodeText(s).length > 248;
    if (d.services && !d.services.length) throw bad("'services', if present, must contain at least one service.");
    d.services?.map(service);
    if (d.name !== undefined && long(d.name)) throw bad('A device name can\'t be longer than 248 bytes.');
    if (d.namePrefix !== undefined) { if (d.namePrefix === '') throw bad("'namePrefix', if present, must be non-empty."); if (long(d.namePrefix)) throw bad('A device name can\'t be longer than 248 bytes.'); }
    const seen = new Set();
    for (const m of d.manufacturerData ?? []) { const id = Number(m.companyIdentifier); if (m.companyIdentifier === undefined || !(id >= 0 && id <= 65535)) throw bad("Failed to read the 'companyIdentifier' property."); if (seen.has(id)) throw bad("'companyIdentifier' must be unique."); seen.add(id); mask(m); }
    for (const m of d.serviceData ?? []) { service(m.service); mask(m); }
  };
  const bluetooth = shapes(`
BluetoothUUID | .getService(1 .getCharacteristic(1 .getDescriptor(1 .canonicalUUID(1
Bluetooth : EventTarget | getAvailability{ requestDevice{
BluetoothDevice : EventTarget | id name gatt ongattserverdisconnected!
BluetoothRemoteGATTServer | device connected connect{ disconnect( getPrimaryService{1 getPrimaryServices{
BluetoothRemoteGATTService : EventTarget | device uuid isPrimary getCharacteristic{1 getCharacteristics{
BluetoothRemoteGATTCharacteristic : EventTarget | service uuid properties value getDescriptor{1 getDescriptors{ readValue{ writeValue{1 writeValueWithResponse{1 writeValueWithoutResponse{1 startNotifications{ stopNotifications{ oncharacteristicvaluechanged!
BluetoothRemoteGATTDescriptor | characteristic uuid value readValue{ writeValue{1
BluetoothCharacteristicProperties | broadcast read writeWithoutResponse write notify indicate authenticatedSignedWrites reliableWrite writableAuxiliaries
`, {
    BluetoothUUID: { getService: name(SERVICES, 'Service'), getCharacteristic: name(CHARACTERISTICS, 'Characteristic'), getDescriptor: name(DESCRIPTORS, 'Descriptor'), canonicalUUID: (s, v) => { v = Number(v); if (!(v >= 0 && v <= 0xffffffff)) throw new TypeError("Failed to execute 'canonicalUUID' on 'BluetoothUUID': Value is outside the 'unsigned long' value range."); return canonical(v); } },
    Bluetooth: {
      async getAvailability() { if (!N.allows('bluetooth')) return false; await later(); return false; },
      async requestDevice(s, options = undefined) {
        const how = "Failed to execute 'requestDevice' on 'Bluetooth'";
        const o = read(options, 'RequestDeviceOptions', [['acceptAllDevices', flag, false], ['exclusionFilters', (v) => sequence(v)], ['filters', (v) => sequence(v)], ['optionalManufacturerData', (v) => sequence(v), []], ['optionalServices', (v) => sequence(v), []]]);
        if (!active()) throw error('InvalidStateError', `${how}: The document is not active.`);
        allowed('bluetooth', how);
        if (N.activation() < 2) throw error('SecurityError', `${how}: Must be handling a user gesture to show a permission request.`);
        if (o.exclusionFilters && !o.filters) throw bad("'filters' member must be present if 'exclusionFilters' is present.");
        if (o.exclusionFilters && !o.exclusionFilters.length) throw bad("'exclusionFilters' member must be non-empty to exclude any device.");
        if (!!o.filters === o.acceptAllDevices) throw bad("Either 'filters' should be present or 'acceptAllDevices' should be true, but not both.");
        if (o.filters && !o.filters.length) throw bad("'filters' member must be non-empty to find any devices.");
        o.filters?.forEach((f) => filter(f)); o.exclusionFilters?.forEach((f) => filter(f)); o.optionalServices.map(service);
        throw error('NotFoundError', 'Bluetooth adapter not available.');
      },
    },
    BluetoothRemoteGATTServer: inert('connect disconnect getPrimaryService getPrimaryServices', 'NetworkError'),
    BluetoothRemoteGATTService: inert('getCharacteristic getCharacteristics', 'NetworkError'),
    BluetoothRemoteGATTCharacteristic: inert('getDescriptor getDescriptors readValue writeValue writeValueWithResponse writeValueWithoutResponse startNotifications stopNotifications', 'NetworkError'),
    BluetoothRemoteGATTDescriptor: inert('readValue writeValue', 'NetworkError'),
  });
  out.bluetooth = single(bluetooth.Bluetooth.cls, bluetooth.Bluetooth());
}

// ---- MIDI (https://webaudio.github.io/web-midi-api/) ----------------------

{
  let midi;
  const maplike = (name) => { const { cls, of } = midi[name]; pairs(cls, name, (o) => [...of(o).map]); };
  midi = shapes(`
MIDIAccess : EventTarget | inputs outputs onstatechange! sysexEnabled
MIDIPort : EventTarget | id manufacturer name type version state connection onstatechange! open{ close{
MIDIInput : MIDIPort | onmidimessage!
MIDIOutput : MIDIPort | send(1
MIDIInputMap | size get(1 has(1
MIDIOutputMap | size get(1 has(1
`, {
    MIDIPort: { async open() { return this; }, async close() { return this; } }, MIDIOutput: inert('send'),
    ...Object.fromEntries(['MIDIInputMap', 'MIDIOutputMap'].map((n) => [n, { size: (s) => s.map.size, get: (s, k) => s.map.get(`${k}`), has: (s, k) => s.map.has(`${k}`) }])),
  });
  maplike('MIDIInputMap'); maplike('MIDIOutputMap');
  event('MIDIConnectionEvent', [['port', made(() => midi.MIDIPort, 'MIDIPort'), null]]);
  event('MIDIMessageEvent', [['data', (v) => { if (!(v instanceof Uint8Array)) throw new TypeError("Failed to convert value to 'Uint8Array'."); return v; }, null]]);
  out.requestMIDIAccess = async (options) => {
    const o = read(options, 'MIDIOptions', [['software', flag, false], ['sysex', flag, false]]);
    if (!active()) throw error('InvalidStateError', 'The frame is not working.');
    if (!N.allows('midi')) throw error('SecurityError', 'Midi has been disabled in this document by permissions policy.');
    if (!await askFor(['midi'], 'wants to use your MIDI devices')) throw error('NotAllowedError', 'Permission was not granted.');
    return midi.MIDIAccess({ inputs: midi.MIDIInputMap({ map: new Map() }), outputs: midi.MIDIOutputMap({ map: new Map() }), sysexEnabled: o.sysex });
  };
}

// ---- headsets (https://immersive-web.github.io/webxr/) --------------------

{
  const point = (v, w) => { const { x = 0, y = 0, z = 0, w: u = w } = v === undefined ? {} : dictionary(v, 'DOMPointInit'); return [x, y, z, u].map((n) => dbl(n)); };
  const frozenPoint = (l) => new T.DOMPointReadOnly(...l);
  const times = (a, b) => { const o = []; for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) { let n = 0; for (let k = 0; k < 4; k++) n += a[k * 4 + r] * b[c * 4 + k]; o.push(n); } return o; };
  const rigid = ([px, py, pz], [x, y, z, w]) => ({ p: [px, py, pz, 1], q: [x, y, z, w],
    m: [1 - 2 * (y * y + z * z), 2 * (x * y + z * w), 2 * (x * z - y * w), 0, 2 * (x * y - z * w), 1 - 2 * (x * x + z * z), 2 * (y * z + x * w), 0, 2 * (x * z + y * w), 2 * (y * z - x * w), 1 - 2 * (x * x + y * y), 0, px, py, pz, 1] });
  const inverse = (s) => { const [x, y, z, w] = s.q, m = s.m, [px, py, pz] = s.p; return rigid([0, 1, 2].map((r) => -(m[r * 4] * px + m[r * 4 + 1] * py + m[r * 4 + 2] * pz) || 0), [-x || 0, -y || 0, -z || 0, w]); };
  /** One after the other, as matrices do it. */
  const after = (a, b) => { const [x, y, z, w] = a.q, [u, v, t, s] = b.q, m = times(a.m, b.m); return rigid(m.slice(12, 15), [w * u + x * s + y * t - z * v, w * v - x * t + y * s + z * u, w * t + x * v - y * u + z * s, w * s - x * u - y * v - z * t]); };
  const HERE = rigid([0, 0, 0], [0, 0, 0, 1]);
  let xr;
  const gone = () => { throw error('InvalidStateError', 'XRSession has already ended.'); };
  const spaceOf = (o) => xr.XRSpace.of(o).offset ?? HERE;
  const view = (s) => {
    const { layer, near, far, fov } = s.render, a = layer ? xr.XRWebGLLayer.of(layer) : null, ratio = a ? a.gl.drawingBufferWidth / Math.max(a.gl.drawingBufferHeight, 1) : 1, f = 1 / Math.tan((fov ?? Math.PI / 2) / 2);
    return new Float32Array([f / ratio, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) / (near - far), -1, 0, 0, 2 * far * near / (near - far), 0]);
  };
  const inFrame = (s, how) => { if (!s.active) throw error('InvalidStateError', `Failed to execute '${how}' on 'XRFrame': XRFrame access outside the callback that produced it is invalid.`); };
  const end = (s) => { if (s.ended) return; s.ended = true; for (const n of s.waits.values()) global.cancelAnimationFrame(n); s.waits.clear(); fire(s.self, new xrEvents.XRSessionEvent('end', { session: s.self })); };
  const eventsOf = 'onend! oninputsourceschange! onselect! onselectstart! onselectend! onsqueeze! onsqueezestart! onsqueezeend! onvisibilitychange! onvisibilitymaskchange!';
  const rest = `
XRLayer : EventTarget |
XRCompositionLayer : XRLayer | layout blendTextureSourceAlpha= forceMonoPresentation= opacity= mipLevels needsRedraw destroy(
XRCubeLayer : XRCompositionLayer | space= orientation= onredraw!
XRCylinderLayer : XRCompositionLayer | space= transform= radius= centralAngle= aspectRatio= onredraw!
XREquirectLayer : XRCompositionLayer | space= transform= radius= centralHorizontalAngle= upperVerticalAngle= lowerVerticalAngle= onredraw!
XRProjectionLayer : XRCompositionLayer | textureWidth textureHeight textureArrayLength ignoreDepthValues fixedFoveation= deltaPose=
XRQuadLayer : XRCompositionLayer | space= transform= width= height= onredraw!
XRAnchor | anchorSpace delete(
XRAnchorSet | size has(1
XRDepthInformation | width height normDepthBufferFromNormView rawValueToMeters projectionMatrix transform
XRCPUDepthInformation : XRDepthInformation | data getDepthInMeters(2
XRWebGLDepthInformation : XRDepthInformation | texture
XRCamera | width height
XRHand | size get(1
XRHitTestResult | createAnchor{ getPose(1
XRHitTestSource | cancel(
XRTransientInputHitTestResult | inputSource results
XRTransientInputHitTestSource | cancel(
XRInputSource | gamepad hand handedness targetRayMode targetRaySpace gripSpace profiles
XRInputSourceArray | length
XRJointSpace : XRSpace | jointName
XRJointPose : XRPose | radius
XRLightEstimate | sphericalHarmonicsCoefficients primaryLightDirection primaryLightIntensity
XRLightProbe : EventTarget | probeSpace onreflectionchange!
XRPlane | planeSpace polygon orientation lastChangedTime semanticLabel
XRPlaneSet | size has(1
XRSubImage | viewport
XRWebGLSubImage : XRSubImage | colorTexture depthStencilTexture motionVectorTexture imageIndex colorTextureWidth colorTextureHeight depthStencilTextureWidth depthStencilTextureHeight motionVectorTextureWidth motionVectorTextureHeight
XRBoundedReferenceSpace : XRReferenceSpace | boundsGeometry
XRDOMOverlayState | type
XRWebGLBinding | new(2 nativeProjectionScaleFactor usesDepthValues createProjectionLayer( createQuadLayer( createCylinderLayer( createEquirectLayer( createCubeLayer( getCameraImage(1 getDepthInformation(1 getReflectionCubeMap(1 getSubImage(2 getViewSubImage(2`;
  const isGL = (gl) => global.WebGLRenderingContext && gl instanceof global.WebGLRenderingContext || global.WebGL2RenderingContext && gl instanceof global.WebGL2RenderingContext;
  const setOf = { size: (s) => s.set.size, has: (s, v) => s.set.has(v) }, none = (names) => inert(names, 'NotSupportedError');
  xr = shapes(`
XRSystem : EventTarget | isSessionSupported{1 requestSession{1 ondevicechange!
XRRigidTransform | new(0 position orientation matrix inverse
XRRay | new(0 origin direction matrix
XRSpace : EventTarget |
XRReferenceSpace : XRSpace | getOffsetReferenceSpace(1 onreset!
XRPose | transform emulatedPosition
XRViewerPose : XRPose | views
XRView | camera isFirstPersonObserver eye index recommendedViewportScale requestViewportScale(1 projectionMatrix transform
XRViewport | x y width height
XRRenderState | depthNear depthFar inlineVerticalFieldOfView baseLayer layers
XRFrame | createAnchor{2 trackedAnchors getDepthInformation(1 getJointPose(2 fillJointRadii(2 fillPoses(3 getHitTestResults(1 getHitTestResultsForTransientInput(1 getLightEstimate(1 detectedPlanes session getViewerPose(1 getPose(2
XRSession : EventTarget | environmentBlendMode interactionMode depthUsage depthDataFormat depthType depthActive pauseDepthSensing( resumeDepthSensing( domOverlayState requestHitTestSource{1 requestHitTestSourceForTransientInput{1 requestLightProbe{ preferredReflectionFormat initiateRoomCapture{ visibilityState renderState inputSources enabledFeatures updateRenderState( requestReferenceSpace{1 requestAnimationFrame(1 cancelAnimationFrame(1 end{ maxRenderLayers ${eventsOf}
${rest.trim()}
XRWebGLLayer : XRLayer | new(2 antialias ignoreDepthValues framebuffer framebufferWidth framebufferHeight getViewport(1 fixedFoveation= .getNativeFramebufferScaleFactor(1`, {
    XRSystem: {
      async isSessionSupported(s, mode) { mode = among(['inline', 'immersive-vr', 'immersive-ar'], 'XRSessionMode')(mode); allowed('xr-spatial-tracking', "Failed to execute 'isSessionSupported' on 'XRSystem'"); await later(); return mode === 'inline'; },
      async requestSession(s, mode, options = undefined) {
        const how = "Failed to execute 'requestSession' on 'XRSystem'";
        mode = among(['inline', 'immersive-vr', 'immersive-ar'], 'XRSessionMode')(mode);
        const o = read(options, 'XRSessionInit', [['optionalFeatures', (v) => sequence(v).map(str), []], ['requiredFeatures', (v) => sequence(v).map(str), []]]);
        if (!active()) throw error('InvalidStateError', `${how}: The document is not active.`);
        if (mode !== 'inline') {
          if (N.activation() < 2) throw error('SecurityError', `${how}: The requested session requires user activation.`);
          throw error('NotSupportedError', `${how}: The specified session configuration is not supported.`);
        }
        if (o.requiredFeatures.some((f) => f !== 'viewer')) throw error('NotSupportedError', `${how}: The specified session configuration is not supported.`);
        await later();
        const state = { ended: false, waits: new Map(), count: 0, render: { near: 0.1, far: 1000, fov: Math.PI / 2, layer: null }, next: null, environmentBlendMode: 'opaque', interactionMode: 'screen-space', visibilityState: 'visible', enabledFeatures: frozen(['viewer']), inputSources: xr.XRInputSourceArray({ length: 0 }), domOverlayState: null, preferredReflectionFormat: 'srgba8', maxRenderLayers: 1, depthActive: null };
        state.self = xr.XRSession(state);
        return state.self;
      },
    },
    XRRigidTransform: {
      new(position = undefined, orientation = undefined) {
        const p = point(position, 1), q = point(orientation, 1), n = Math.hypot(...q);
        if (p[3] !== 1) throw new TypeError("Failed to construct 'XRRigidTransform': W component of DOMPointInit must be 1.0");
        if (!n) throw error('InvalidStateError', "Failed to construct 'XRRigidTransform': Orientation is composed of invalid values.");
        return rigid(p, q.map((v) => v / n));
      },
      position: (s) => s.position ??= frozenPoint(s.p), orientation: (s) => s.orientation ??= frozenPoint(s.q), matrix: (s) => s.matrix ??= new Float32Array(s.m),
      inverse(s) { if (!s.inverse) { const i = inverse(s), o = xr.XRRigidTransform(i); i.inverse = this; s.inverse = o; } return s.inverse; },
    },
    XRRay: {
      new(from = undefined, direction = undefined) {
        const how = "Failed to construct 'XRRay'";
        let o = [0, 0, 0, 1], d = [0, 0, -1, 0];
        if (xr.XRRigidTransform.is(from)) { const { m } = xr.XRRigidTransform.of(from); o = [m[12], m[13], m[14], 1]; d = [-m[8] || 0, -m[9] || 0, -m[10] || 0, 0]; }
        else {
          o = point(from, 1);
          if (direction !== undefined) { const { x = 0, y = 0, z = -1, w = 0 } = dictionary(direction, 'XRRayDirectionInit'); d = [x, y, z, w].map((n) => dbl(n)); }
          if (o[3] !== 1) throw new TypeError(`${how}: Origin W value must be 1.`);
          if (d[3] !== 0) throw new TypeError(`${how}: Direction W value must be 0.`);
        }
        const n = Math.hypot(...d);
        if (!n) throw new TypeError(`${how}: Direction must not be a zero vector.`);
        return { o, d: d.map((v) => v / n) };
      },
      origin: (s) => s.origin ??= frozenPoint(s.o), direction: (s) => s.direction ??= frozenPoint(s.d),
      matrix(s) {
        if (s.matrix) return s.matrix;
        // Turns -Z into the direction, the short way round.
        const [x, y, z] = s.d, c = -z, k = c > -1 + 1e-12 ? 1 / (1 + c) : 0, [px, py, pz] = s.o, a = [y, -x, 0];
        const m = k ? [c + a[0] * a[0] * k, a[0] * a[1] * k, -a[1], 0, a[0] * a[1] * k, c + a[1] * a[1] * k, a[0], 0, a[1], -a[0], c, 0, px, py, pz, 1] : [-1, 0, 0, 0, 0, 1, 0, 0, 0, 0, -1, 0, px, py, pz, 1];
        return s.matrix = new Float32Array(m);
      },
    },
    XRReferenceSpace: { getOffsetReferenceSpace: (s, t) => xr.XRReferenceSpace({ session: s.session, offset: after(s.offset ?? HERE, xr.XRRigidTransform.of(t)) }) },
    XRView: { requestViewportScale: () => undefined },
    XRFrame: {
      ...inert('createAnchor getDepthInformation getJointPose fillJointRadii fillPoses getHitTestResults getHitTestResultsForTransientInput getLightEstimate'),
      trackedAnchors: () => xr.XRAnchorSet({ set: new Set() }), detectedPlanes: () => xr.XRPlaneSet({ set: new Set() }),
      session: (s) => s.session.self,
      getViewerPose(s, space) {
        inFrame(s, 'getViewerPose');
        if (!s.animates) throw error('InvalidStateError', "Failed to execute 'getViewerPose' on 'XRFrame': getViewerPose can only be called on XRFrame objects passed to XRSession.requestAnimationFrame callbacks.");
        const o = xr.XRSpace.of(space);
        if (o.session !== s.session) throw error('InvalidStateError', "Failed to execute 'getViewerPose' on 'XRFrame': XRSpace and XRFrame sessions do not match.");
        const transform = xr.XRRigidTransform(inverse(spaceOf(space)));
        return xr.XRViewerPose({ transform, emulatedPosition: false, views: frozen([xr.XRView({ session: s.session, eye: 'none', index: 0, camera: null, isFirstPersonObserver: false, recommendedViewportScale: null, projectionMatrix: view(s.session), transform })]) });
      },
      getPose(s, a, b) { inFrame(s, 'getPose'); if (xr.XRSpace.of(a).session !== s.session || xr.XRSpace.of(b).session !== s.session) throw error('InvalidStateError', "Failed to execute 'getPose' on 'XRFrame': XRSpace and XRFrame sessions do not match."); return xr.XRPose({ transform: xr.XRRigidTransform(after(inverse(spaceOf(b)), spaceOf(a))), emulatedPosition: false }); },
    },
    XRSession: {
      ...none('pauseDepthSensing resumeDepthSensing requestHitTestSource requestHitTestSourceForTransientInput requestLightProbe initiateRoomCapture'),
      depthUsage: () => { throw error('InvalidStateError', 'Depth sensing is not enabled.'); }, depthDataFormat: () => { throw error('InvalidStateError', 'Depth sensing is not enabled.'); }, depthType: () => { throw error('InvalidStateError', 'Depth sensing is not enabled.'); },
      renderState: (s) => { const { near, far, fov, layer } = s.render; return s.shown ??= xr.XRRenderState({ depthNear: near, depthFar: far, inlineVerticalFieldOfView: fov, baseLayer: layer, layers: frozen([]) }); },
      updateRenderState(s, state = undefined) {
        const how = "Failed to execute 'updateRenderState' on 'XRSession'", o = read(state, 'XRRenderStateInit', [['baseLayer', orNull(made(() => xr.XRWebGLLayer, 'XRWebGLLayer'))], ['depthFar', dbl], ['depthNear', dbl], ['inlineVerticalFieldOfView', dbl], ['layers', orNull((v) => sequence(v))]]);
        if (s.ended) gone();
        if (o.baseLayer && xr.XRWebGLLayer.of(o.baseLayer).session !== s) throw error('InvalidStateError', `${how}: Incompatible XRLayer. Layers must be created with the same session they are used with.`);
        if (o.layers) throw error('NotSupportedError', `${how}: Session does not support layers.`);
        const n = s.next ?? { ...s.render };
        if (o.baseLayer !== undefined) n.layer = o.baseLayer;
        if (o.depthNear !== undefined) n.near = Math.max(0, o.depthNear);
        if (o.depthFar !== undefined) n.far = Math.max(0, o.depthFar);
        if (o.inlineVerticalFieldOfView !== undefined) n.fov = Math.min(Math.max(o.inlineVerticalFieldOfView, 0.01), 3.13);
        s.next = n;
      },
      async requestReferenceSpace(s, type) {
        type = among(['viewer', 'local', 'local-floor', 'bounded-floor', 'unbounded'], 'XRReferenceSpaceType')(type);
        if (s.ended) gone();
        if (type !== 'viewer') throw error('NotSupportedError', "Failed to execute 'requestReferenceSpace' on 'XRSession': This device does not support the requested reference space type.");
        return xr.XRReferenceSpace({ session: s, offset: null });
      },
      requestAnimationFrame(s, f) {
        if (!callable(f)) throw new TypeError("Failed to execute 'requestAnimationFrame' on 'XRSession': parameter 1 is not of type 'Function'.");
        if (s.ended) return 0;
        const id = ++s.count;
        s.waits.set(id, global.requestAnimationFrame((time) => {
          if (!s.waits.delete(id)) return;
          if (s.next) { s.render = s.next; s.next = null; s.shown = null; }
          // Nothing is drawn, and so nobody called, without a place for it.
          if (!s.render.layer) { s.waits.set(id, 0); s.held ??= []; s.held.push([id, f]); again(s); return; }
          run(s, f, time);
        }));
        return id;
      },
      cancelAnimationFrame(s, id) { const n = s.waits.get(id | 0); s.waits.delete(id | 0); if (n) global.cancelAnimationFrame(n); },
      async end(s) { if (s.ended) gone(); end(s); },
    },
    XRWebGLLayer: {
      new(session, gl, init = undefined) {
        const how = "Failed to construct 'XRWebGLLayer'", s = xr.XRSession.of(session);
        if (!isGL(gl)) throw new TypeError(`${how}: Failed to convert value to 'WebGLRenderingContext'.`);
        const o = read(init, 'XRWebGLLayerInit', [['alpha', flag, true], ['antialias', flag, true], ['depth', flag, true], ['framebufferScaleFactor', dbl, 1], ['ignoreDepthValues', flag, false], ['stencil', flag, false]]);
        if (s.ended) throw error('InvalidStateError', `${how}: Cannot create an XRWebGLLayer for an XRSession which has already ended.`);
        if (gl.isContextLost()) throw error('InvalidStateError', `${how}: Cannot create an XRWebGLLayer with a lost WebGL context.`);
        return { session: s, gl, antialias: gl.getContextAttributes().antialias, ignoreDepthValues: true, framebuffer: null, fixedFoveation: null };
      },
      framebufferWidth: (s) => s.gl.drawingBufferWidth, framebufferHeight: (s) => s.gl.drawingBufferHeight, 'fixedFoveation=': () => undefined,
      getViewport(s, v) { const w = xr.XRView.of(v); if (w.session !== s.session) throw error('InvalidStateError', "Failed to execute 'getViewport' on 'XRWebGLLayer': View is not from the same session as the layer."); return xr.XRViewport({ x: 0, y: 0, width: s.gl.drawingBufferWidth, height: s.gl.drawingBufferHeight }); },
      getNativeFramebufferScaleFactor(_, session) { return xr.XRSession.of(session).ended ? 0 : 1; },
    },
    XRWebGLBinding: { new(session, gl) { const s = xr.XRSession.of(session); if (s.ended) throw error('InvalidStateError', "Failed to construct 'XRWebGLBinding': Cannot create an XRWebGLBinding for an XRSession which has already ended."); throw error('InvalidStateError', "Failed to construct 'XRWebGLBinding': Cannot create an XRWebGLBinding for an inline XRSession."); }, ...inert('createProjectionLayer createQuadLayer createCylinderLayer createEquirectLayer createCubeLayer getCameraImage getDepthInformation getReflectionCubeMap getSubImage getViewSubImage') },
    XRCompositionLayer: { destroy: () => undefined }, XRAnchor: { delete: () => undefined }, XRHitTestSource: { cancel: () => undefined }, XRTransientInputHitTestSource: { cancel: () => undefined },
    XRHitTestResult: inert('createAnchor getPose'), XRCPUDepthInformation: inert('getDepthInMeters'), XRHand: { size: (s) => s.map.size, get: (s, k) => s.map.get(k) }, XRAnchorSet: setOf, XRPlaneSet: setOf,
  });
  const run = (s, f, time) => { const state = { session: s, active: true, animates: true }, o = xr.XRFrame(state); call(f, global, time, o); state.active = false; };
  const again = (s) => { if (s.waiting) return; s.waiting = true; global.requestAnimationFrame((time) => { s.waiting = false; if (s.ended) return; if (s.next) { s.render = s.next; s.next = null; s.shown = null; } if (!s.render.layer) return again(s); for (const [id, f] of s.held.splice(0)) if (s.waits.delete(id)) run(s, f, time); }); };
  const session = ['session', made(() => xr.XRSession, 'XRSession'), REQUIRED], source = made(() => xr.XRInputSource, 'XRInputSource'), sources = (l) => frozen(sequence(l).map(source));
  const xrEvents = { XRSessionEvent: event('XRSessionEvent', [session]) };
  event('XRInputSourceEvent', [['frame', made(() => xr.XRFrame, 'XRFrame'), REQUIRED], ['inputSource', source, REQUIRED]]);
  event('XRInputSourcesChangeEvent', [['added', sources, REQUIRED], ['removed', sources, REQUIRED], session]);
  event('XRReferenceSpaceEvent', [['referenceSpace', made(() => xr.XRReferenceSpace, 'XRReferenceSpace'), REQUIRED], ['transform', orNull(made(() => xr.XRRigidTransform, 'XRRigidTransform')), null]]);
  event('XRLayerEvent', [['layer', made(() => xr.XRLayer, 'XRLayer'), REQUIRED]]);
  event('XRVisibilityMaskChangeEvent', [['eye', among(['none', 'left', 'right'], 'XREye'), REQUIRED], ['index', uint, REQUIRED], ['indices', any, REQUIRED], session, ['vertices', any, REQUIRED]]);
  for (const n of ['XRAnchorSet', 'XRPlaneSet']) {
    const { cls, of } = xr[n], values = function () { return of(this).set.values(); };
    extend(cls.prototype, { values, keys() { return of(this).set.values(); }, entries() { return of(this).set.entries(); }, forEach(f, self = undefined) { of(this).set.forEach((v) => Reflect.apply(f, self, [v, v, this])); } });
    Object.defineProperty(cls.prototype, Symbol.iterator, { value: cls.prototype.values, writable: true, configurable: true });
  }
  pairs(xr.XRHand.cls, 'XRHand', (o) => [...xr.XRHand.of(o).map]);
  for (const k of ['keys', 'values', 'entries', 'forEach', Symbol.iterator]) Object.defineProperty(xr.XRInputSourceArray.cls.prototype, k, { value: Array.prototype[k], writable: true, configurable: true, enumerable: typeof k === 'string' });
  out.xr = single(xr.XRSystem.cls, xr.XRSystem());
}

// ---- other displays (https://w3c.github.io/presentation-api/) --------------

{
  let shown;
  const address = (v, how) => { const p = N.url(usv(v), baseURL()); if (!p) throw error('SyntaxError', `${how}: '${v}' can't be resolved to a valid URL.`); return p; };
  shown = shapes(`
Presentation | defaultRequest= receiver
PresentationRequest : EventTarget | new(1 start{ reconnect{1 getAvailability{ onconnectionavailable!
PresentationAvailability : EventTarget | value onchange!
PresentationConnection : EventTarget | id url state close( terminate( onconnect! onclose! onterminate! binaryType= onmessage! send(1
PresentationReceiver | connectionList
PresentationConnectionList : EventTarget | connections onconnectionavailable!
`, {
    Presentation: { defaultRequest: (s) => s.request ?? null, 'defaultRequest=': (v, s) => { s.request = v === null ? null : made(() => shown.PresentationRequest, 'PresentationRequest')(v); }, receiver: () => null },
    PresentationRequest: {
      new(urls) {
        const how = "Failed to construct 'PresentationRequest'", l = (urls !== null && typeof urls === 'object' && callable(urls[Symbol.iterator]) ? [...urls] : [urls]).map((u) => address(u, how));
        if (!l.length) throw error('NotSupportedError', `${how}: An empty sequence of URLs is not supported.`);
        if (l.some((p) => p[PROTOCOL] === 'http:' && !/^https?:\/\/(localhost|127\.|\[::1\])/.test(p[HREF]))) throw error('SecurityError', `${how}: Presentation of an insecure document [${l[0][HREF]}] is prohibited from a secure context.`);
        const known = l.filter((p) => /^(https?|cast|cast-dial):$/.test(p[PROTOCOL]));
        if (!known.length) throw error('NotSupportedError', `${how}: The URLs are not supported.`);
        return { urls: known, there: null };
      },
      async start() {
        if (N.activation() < 2) throw error('InvalidAccessError', 'PresentationRequest::start() requires user gesture.');
        throw error('NotFoundError', 'No screens found.');
      },
      async reconnect(s, id) { throw error('NotFoundError', `Presentation connection with ID '${id}' cannot be found.`); },
      getAvailability(s) { return Promise.resolve(s.there ??= shown.PresentationAvailability({ value: false })); },
    },
    PresentationConnection: inert('close terminate send'),
  });
  event('PresentationConnectionAvailableEvent', [['connection', made(() => shown.PresentationConnection, 'PresentationConnection'), REQUIRED]]);
  event('PresentationConnectionCloseEvent', [['message', usv, ''], ['reason', among(['error', 'closed', 'wentaway'], 'PresentationConnectionCloseReason'), REQUIRED]]);
  out.presentation = shown.Presentation();
}

// ---- payments (https://w3c.github.io/payment-request/) ---------------------

{
  const how = "Failed to construct 'PaymentRequest'", bad = (why) => new TypeError(`${how}: ${why}`);
  const amount = (v, positive) => {
    const d = read(v, 'PaymentCurrencyAmount', [['currency', str, REQUIRED], ['value', str, REQUIRED]]);
    if (!/^[a-z]{3}$/i.test(d.currency)) throw new RangeError(`${how}: '${d.currency}' is not a valid ISO 4217 currency code, should be well-formed 3-letter alphabetic code.`);
    if (!/^-?\d+(\.\d+)?$/.test(d.value)) throw bad(`'${d.value}' is not a valid amount format`);
    if (positive && d.value[0] === '-') throw bad('Total amount value should be non-negative');
    return d;
  };
  const item = (positive) => (v) => read(v, 'PaymentItem', [['amount', (a) => amount(a, positive), REQUIRED], ['label', str, REQUIRED], ['pending', flag, false]]);
  const items = (v) => sequence(v).map(item(false));
  const data = (v) => { if (v === null || typeof v !== 'object' && !callable(v)) throw bad("The provided value is not of type 'object'."); return JSON.stringify(v); };
  const method = (m) => { if (!m.includes(':')) return /^[a-z]+[0-9a-z]*(-[a-z]+[0-9a-z]*)*$/.test(m); const p = N.url(m); return !!p && (p[PROTOCOL] === 'https:' && !p[3] && !p[4] || p[PROTOCOL] === 'http:' && /^http:\/\/localhost/.test(p[HREF])); };
  const named = (m) => { if (!method(m)) throw new RangeError(`${how}: Invalid payment method identifier format`); return m; };
  const option = (v) => read(v, 'PaymentShippingOption', [['amount', (a) => amount(a, false), REQUIRED], ['id', str, REQUIRED], ['label', str, REQUIRED], ['selected', flag, false]]);
  const modifiers = (v) => sequence(v).map((m) => read(m, 'PaymentDetailsModifier', [['additionalDisplayItems', items, []], ['data', data], ['supportedMethods', (s) => named(`${s}`), REQUIRED], ['total', item(true)]]));
  let payment;
  // One at a time in all of the page.
  const page = N.shared();
  const waits = new WeakMap();
  payment = shapes(`
PaymentRequest : EventTarget | new(2 show{ abort{ canMakePayment{ hasEnrolledInstrument{ id shippingAddress shippingOption shippingType onshippingaddresschange! onshippingoptionchange! onpaymentmethodchange! .securePaymentConfirmationAvailability{ .getSecurePaymentConfirmationCapabilities{
PaymentResponse : EventTarget | toJSON( requestId methodName details shippingAddress shippingOption payerName payerEmail payerPhone complete{ retry{ onpayerdetailchange!
PaymentAddress | addressLine city country dependentLocality organization phone postalCode recipient region sortingCode toJSON(
PaymentRequestUpdateEvent : Event | new(1 updateWith(1
PaymentMethodChangeEvent : PaymentRequestUpdateEvent | new(1 methodName methodDetails
`, {
    PaymentRequest: {
      new(methods, details, options = undefined) {
        const list = sequence(methods).map((m) => read(m, 'PaymentMethodData', [['data', any], ['supportedMethods', str, REQUIRED]]));
        const o = read(options, 'PaymentOptions', [['requestBillingAddress', flag, false], ['requestPayerEmail', flag, false], ['requestPayerName', flag, false], ['requestPayerPhone', flag, false], ['requestShipping', flag, false], ['shippingType', among(['shipping', 'delivery', 'pickup'], 'PaymentShippingType'), 'shipping']]);
        if (!N.allows('payment')) throw error('SecurityError', `${how}: Must be in a top-level browsing context or an iframe needs to specify allow="payment" explicitly`);
        if (!list.length) throw bad('At least one payment method is required');
        const seen = new Set();
        for (const m of list) { named(m.supportedMethods); if (seen.has(m.supportedMethods)) throw new RangeError(`${how}: Cannot have duplicate payment methods`); seen.add(m.supportedMethods); if (m.data !== undefined) data(m.data); }
        const d = read(details, 'PaymentDetailsInit', [['displayItems', items, []], ['id', str], ['modifiers', modifiers, []], ['shippingOptions', (v) => sequence(v).map(option)], ['total', item(true), REQUIRED]]);
        const ways = o.requestShipping ? d.shippingOptions ?? [] : [];
        if (new Set(ways.map((w) => w.id)).size !== ways.length) throw bad('Cannot have duplicate shipping option identifiers');
        return { id: d.id ?? uuid(), state: 'created', methods: seen, shippingAddress: null, shippingOption: ways.findLast((w) => w.selected)?.id ?? null, shippingType: o.requestShipping ? o.shippingType : null };
      },
      async show(s, update = undefined) {
        if (!active()) throw error('InvalidStateError', 'Cannot show the payment request');
        if (N.activation() < 2) throw error('SecurityError', 'PaymentRequest.show() requires either transient user activation or delegated payment request capability');
        N.useActivation();
        if (global.document.hidden) throw error('AbortError', 'The page is not visible.');
        if (s.state !== 'created') throw error('InvalidStateError', 'Already called show() once');
        if (page.paying) { s.state = 'closed'; throw error('AbortError', 'Another PaymentRequest UI is already showing in a different tab or window'); }
        s.state = 'interactive'; page.paying = s;
        try { await new Promise((yes, no) => { waits.set(s, no); setTimeout(() => no(error('NotSupportedError', `The payment method "${[...s.methods][0]}" is not supported.`)), 50); }); } finally { page.paying = null; s.state = 'closed'; }
      },
      async abort(s) { if (!active()) throw error('InvalidStateError', 'The page is not active'); if (s.state !== 'interactive') throw error('InvalidStateError', 'No show() or retry() in progress, so nothing to abort'); waits.get(s)(error('AbortError', 'The website has aborted the payment')); },
      async canMakePayment(s) { if (!active()) throw error('InvalidStateError', 'Cannot query payment request'); if (s.state !== 'created') throw error('InvalidStateError', 'Cannot query payment request'); await later(); return false; },
      async hasEnrolledInstrument(s) { if (!active() || s.state !== 'created') throw error('InvalidStateError', 'Cannot query payment request'); await later(); return false; },
      securePaymentConfirmationAvailability: async () => 'unavailable-no-user-verifying-platform-authenticator', getSecurePaymentConfirmationCapabilities: async () => ({}),
    },
    PaymentResponse: inert('toJSON complete retry'), PaymentAddress: inert('toJSON'),
    PaymentRequestUpdateEvent: { up: (s) => [s.type, s.init], new: (type, init = undefined) => ({ type: `${type}`, init }), updateWith(s, p) { if (!this.isTrusted) throw error('InvalidStateError', "Failed to execute 'updateWith' on 'PaymentRequestUpdateEvent': Cannot update details when the event is not trusted"); } },
    PaymentMethodChangeEvent: { up: (s) => [SECRET, s], new: (type, init = undefined) => ({ type: `${type}`, init, ...read(init, 'PaymentMethodChangeEventInit', [['methodDetails', orNull((v) => { if (typeof v !== 'object' && !callable(v)) throw new TypeError("The provided value is not of type 'object'."); return v; }), null], ['methodName', str, '']]) }) },
  });
}

// ---- sharing, colours, screens -------------------------------------------

{
  const parts = (v, how) => {
    const d = read(v, 'ShareData', [['files', (l) => sequence(l).map((f) => { if (!(f instanceof File)) throw new TypeError(`${how}: Failed to convert value to 'File'.`); return f; })], ['text', usv], ['title', usv], ['url', usv]]);
    if (d.files && !d.files.length && d.text === undefined && d.title === undefined && d.url === undefined || !Object.keys(d).length) return null;
    if (d.url !== undefined) { const p = N.url(d.url, baseURL()); if (!p || !/^https?:$/.test(p[PROTOCOL]) && p[PROTOCOL] !== N.url(baseURL())[PROTOCOL]) return null; d.url = p[HREF]; }
    return d;
  };
  let busy = false;
  out.canShare = (data) => active() && parts(data, "Failed to execute 'canShare' on 'Navigator'") !== null;
  /** There is no list of programs to share with: what is shared goes to the
   * clipboard if the user wants that. */
  out.share = async (data) => {
    const how = "Failed to execute 'share' on 'Navigator'";
    if (!active()) throw error('InvalidStateError', `${how}: The document is not fully active.`);
    if (busy) throw error('InvalidStateError', `${how}: An earlier share has not yet completed.`);
    if (N.activation() < 2) throw error('NotAllowedError', `${how}: Must be handling a user gesture to perform a share request.`);
    const d = parts(data, how);
    if (!d) throw new TypeError(`${how}: No known share data fields supplied. If using only new fields (other than title, text and url), you must feature-detect them first.`);
    N.useActivation();
    const text = [d.title, d.text, d.url].filter((x) => x).join('\n');
    busy = true;
    try {
      const id = newId(), yes = await new Promise((f) => { captureSinks.set(id, () => f(N.consented(id))); N.consent(id, `${origin()} wants to share this:\n\n${text || d.files.map((f) => f.name).join('\n')}\n\nCopy it to the clipboard?`); });
      captureSinks.delete(id);
      if (!yes || !text) throw error('AbortError', 'Share canceled');
      N.setClip(['text/plain', T.encodeText(text)]);
    } finally { busy = false; }
  };
}
shapes('EyeDropper | new(0 open{', { EyeDropper: {
  new: () => ({ open: false }),
  async open(s, options = undefined) {
    const o = read(options, 'ColorSelectionOptions', [signal]);
    if (N.activation() < 2) throw error('NotAllowedError', "Failed to execute 'open' on 'EyeDropper': EyeDropper::open() requires user gesture.");
    if (s.open) throw error('InvalidStateError', "Failed to execute 'open' on 'EyeDropper': EyeDropper is already open.");
    if (o.signal?.aborted) throw o.signal.reason;
    const id = newId();
    s.open = true;
    try {
      return await new Promise((yes, no) => {
        o.signal && signalState(o.signal).steps.push(() => { N.pickedPixel(id); no(o.signal.reason); });
        captureSinks.set(id, () => { const c = N.pickedPixel(id); if (c) yes({ sRGBHex: c }); else no(error('AbortError', 'The user canceled the selection.')); });
        N.pickPixel(id);
      });
    } finally { s.open = false; captureSinks.delete(id); }
  },
} });
{
  const { ScreenDetails, ScreenDetailed } = shapes(`
ScreenDetails : EventTarget | screens currentScreen onscreenschange! oncurrentscreenchange!
ScreenDetailed : Screen | left top isPrimary isInternal devicePixelRatio label`, { ScreenDetailed: { up: () => [SECRET] } });
  let all = null, last = '';
  const look = () => {
    const l = N.screens(), list = [], { screen } = global;
    // Without screens to tell of there is the one that all pages see.
    if (!l.length) l.push('', true, global.devicePixelRatio, 0, 0, screen.width, screen.height, 0, 0, screen.availWidth, screen.availHeight, true);
    for (let i = 0; i < l.length; i += 11) {
      const [label, isPrimary, ratio, left, top, width, height, al, at, aw, ah] = l.slice(i, i + 11), by = l.length === 12 ? 1 : ratio, n = (v) => Math.round(v / by);
      const s = { label: label || `Screen ${list.length + 1}`, isPrimary, isInternal: false, devicePixelRatio: ratio, left: n(left), top: n(top) }, o = ScreenDetailed(s);
      screenStates.set(o, { width: n(width), height: n(height), availLeft: n(al), availTop: n(at), availWidth: n(aw), availHeight: n(ah) });
      list.push(o);
    }
    return list;
  };
  const here = (l) => l.find((o) => { const s = ScreenDetailed.of(o), r = screenStates.get(o); return global.screenX >= s.left && global.screenX < s.left + r.width && global.screenY >= s.top && global.screenY < s.top + r.height; }) ?? l.find((o) => o.isPrimary) ?? l[0];
  out.getScreenDetails = async () => {
    const how = "Failed to execute 'getScreenDetails' on 'Window'";
    if (!active()) throw error('InvalidStateError', 'The execution context is not valid.');
    if (!N.allows('window-management')) throw error('NotAllowedError', 'Permissions check failed.');
    if (consent['window-management'] === 'prompt' && N.activation() < 2 || !await askFor(['window-management'], 'wants to manage windows on all your displays')) throw error('NotAllowedError', 'Permission denied.');
    if (!all) {
      const l = look();
      all = ScreenDetails({ screens: frozen(l), currentScreen: here(l) }); last = N.screens().join();
      const watch = () => { const s = N.screens().join(); if (s !== last) { last = s; const l = look(), st = ScreenDetails.of(all); st.screens = frozen(l); st.currentScreen = here(l); fire(all, 'screenschange'); fire(all, 'currentscreenchange'); } setTimeout(watch, 2000); };
      if (last) setTimeout(watch, 2000);
    }
    return all;
  };
}

// ---- small ones -----------------------------------------------------------

{
  const none = () => 0, few = shapes(`
LaunchQueue | setConsumer(1
LaunchParams | targetURL files
NavigatorLogin | setStatus{1
NavigatorManagedData : EventTarget | getManagedConfiguration{1 onmanagedconfigurationchange!
WindowControlsOverlay : EventTarget | visible getTitlebarAreaRect( ongeometrychange!
CrashReportContext | initialize{1 set(2 delete(1
Profiler : EventTarget | sampleInterval stopped new(1 stop{
CropTarget | .fromElement{1
RestrictionTarget | .fromElement{1
`, {
    LaunchQueue: { setConsumer(s, f) { if (!callable(f)) throw new TypeError("Failed to execute 'setConsumer' on 'LaunchQueue': parameter 1 is not of type 'Function'."); s.consumer = f; } },
    NavigatorLogin: { async setStatus(s, v) { among(['logged-in', 'logged-out'], 'LoginStatus')(v); if (origin() === 'null') throw error('SecurityError', 'Cannot set the login status from an opaque origin.'); } },
    NavigatorManagedData: { async getManagedConfiguration(s, keys) { sequence(keys); throw error('NotAllowedError', "Managed configuration is empty. This API is available only for managed apps."); } },
    WindowControlsOverlay: { visible: () => false, getTitlebarAreaRect: () => new T.DOMRect(0, 0, 0, 0) },
    CrashReportContext: {
      async initialize(s, n) { n = Number(n); if (!(n >= 0)) throw new TypeError('The value is out of range.'); if (n > 5242880) throw error('NotAllowedError', 'The requested size is too large.'); if (s.size !== undefined) throw error('InvalidStateError', 'CrashReportContext is already initialized.'); s.size = n; s.map = new Map(); },
      set(s, k, v) { if (s.size === undefined) throw error('InvalidStateError', 'CrashReportContext is not initialized.'); const m = new Map(s.map).set(`${k}`, `${v}`); if (JSON.stringify([...m]).length > s.size) throw error('NotAllowedError', 'Not enough space.'); s.map = m; },
      delete(s, k) { if (s.size === undefined) throw error('InvalidStateError', 'CrashReportContext is not initialized.'); s.map.delete(`${k}`); },
    },
    Profiler: { new(options) { read(options, 'ProfilerInitOptions', [['maxBufferSize', uint, REQUIRED], ['sampleInterval', dbl, REQUIRED]]); throw error('NotAllowedError', "Failed to construct 'Profiler': JS profiling is disabled by Document Policy."); }, ...inert('stop') },
    ...Object.fromEntries(['CropTarget', 'RestrictionTarget'].map((n) => [n, { async fromElement(_, e) { if (!(e instanceof Element)) throw new TypeError(`Failed to execute 'fromElement' on '${n}': parameter 1 is not of type 'Element'.`); let o = targets.get(e); if (!o) targets.set(e, o = {}); return o[n] ??= few[n]({ element: e }); } }])),
  });
  const targets = new WeakMap();
  out.launchQueue = few.LaunchQueue(); out.login = few.NavigatorLogin(); out.managed = single(few.NavigatorManagedData.cls, few.NavigatorManagedData());
  out.windowControlsOverlay = single(few.WindowControlsOverlay.cls, few.WindowControlsOverlay()); out.crashReport = few.CrashReportContext();
  event('InstallResultEvent', [['result', str, '']]);
}

// ---- help with language (https://webmachinelearning.github.io/) ------------

{
  // There are no models here, and pages can ask about that.
  const no = () => error('NotSupportedError', 'The device is unable to create a session to run the model. Please check the result of availability() first.');
  const tag = (v) => { v = `${v}`; try { return T.Intl.getCanonicalLocales(v)[0]; } catch { throw new RangeError(`Invalid language tag: ${v}`); } };
  const tags = (l) => sequence(l).map(tag);
  const model = (name, feature, members) => {
    const options = (v) => read(v, `${name}CreateOptions`, members), stop = [signal];
    const check = (how) => { if (!active()) throw error('InvalidStateError', 'The execution context is not valid.'); if (!N.allows(feature)) throw error('NotAllowedError', `Access denied because the Permission Policy is not enabled.`); };
    return {
      async availability(_, o = undefined) { options(o); if (!active()) throw error('InvalidStateError', 'The execution context is not valid.'); return 'unavailable'; },
      async create(_, o = undefined) { options(o); const { signal } = read(o, `${name}CreateOptions`, stop); check(); if (signal?.aborted) throw signal.reason; throw no(); },
      ...inert('destroy'),
    };
  };
  const length = among(['short', 'medium', 'long'], 'SummarizerLength');
  shapes(`
Translator | .create{1 .availability{1 translate{1 translateStreaming(1 sourceLanguage targetLanguage measureInputUsage{1 inputQuota destroy(
LanguageDetector | .create{ .availability{ detect{1 expectedInputLanguages measureInputUsage{1 inputQuota destroy(
LanguageModel : EventTarget | .create{ .availability{ prompt{1 promptStreaming(1 append{1 measureContextUsage{1 contextUsage contextWindow oncontextoverflow! clone{ destroy(
Summarizer | .create{ .availability{ summarize{1 summarizeStreaming(1 sharedContext type format length expectedInputLanguages expectedContextLanguages outputLanguage measureInputUsage{1 inputQuota destroy(
CreateMonitor : EventTarget | ondownloadprogress!
`, {
    Translator: { ...model('Translator', 'translator', [['sourceLanguage', tag, REQUIRED], ['targetLanguage', tag, REQUIRED]]), ...inert('translate translateStreaming measureInputUsage') },
    LanguageDetector: { ...model('LanguageDetector', 'language-detector', [['expectedInputLanguages', tags]]), ...inert('detect measureInputUsage') },
    LanguageModel: { ...model('LanguageModel', 'language-model', [['expectedInputs', (v) => sequence(v)], ['expectedOutputs', (v) => sequence(v)]]), ...inert('prompt promptStreaming append measureContextUsage clone') },
    Summarizer: { ...model('Summarizer', 'summarizer', [['expectedContextLanguages', tags], ['expectedInputLanguages', tags], ['format', among(['plain-text', 'markdown'], 'SummarizerFormat')], ['length', length], ['outputLanguage', tag], ['type', among(['tldr', 'teaser', 'key-points', 'headline'], 'SummarizerType')]]), ...inert('summarize summarizeStreaming measureInputUsage') },
  });
}

// ---- what else there is --------------------------------------

{
  const { Viewport, StyleMedia, FontData } = shapes(`
NotRestoredReasonDetails | reason toJSON(
NotRestoredReasons | src id name url reasons children toJSON(
PerformanceTimingConfidence | randomizedTriggerRate value toJSON(
PerformanceSoftNavigation : PerformanceEntry | navigationType interactionId getLargestInteractionContentfulPaint( paintTime presentationTime
InteractionContentfulPaint : PerformanceEntry | largestContentfulPaint interactionId toJSON( paintTime presentationTime
CaptureController : EventTarget | new(0 setFocusBehavior(1 getSupportedZoomLevels( zoomLevel increaseZoomLevel{ decreaseZoomLevel{ resetZoomLevel{ onzoomlevelchange! forwardWheel{1
Viewport | segments
StyleMedia | type matchMedium(1
OTPCredential : Credential | code
BrowserCaptureMediaStreamTrack : MediaStreamTrack | cropTo{ restrictTo{
FontData | postscriptName fullName family style blob{
DOMError | new(1 message name
`, {
    NotRestoredReasonDetails: inert('toJSON'), NotRestoredReasons: inert('toJSON'), PerformanceTimingConfidence: inert('toJSON'),
    PerformanceSoftNavigation: inert('getLargestInteractionContentfulPaint'), InteractionContentfulPaint: inert('toJSON'),
    CaptureController: { new: () => ({ zoomLevel: null }), up: () => [], setFocusBehavior(s, v) { among(['focus-capturing-application', 'focus-captured-surface', 'no-focus-change'], 'CaptureStartFocusBehavior')(v); }, getSupportedZoomLevels() { throw error('InvalidStateError', "Failed to execute 'getSupportedZoomLevels' on 'CaptureController': getDisplayMedia() has not been called yet."); }, ...inert('increaseZoomLevel decreaseZoomLevel resetZoomLevel forwardWheel') },
    DOMError: { new: (name, message = '') => ({ name: `${name}`, message: `${message}` }) },
    Viewport: { segments: () => null },
    StyleMedia: { hidden: true, type: () => 'screen', matchMedium: (s, q) => global.matchMedia(q).matches },
    BrowserCaptureMediaStreamTrack: inert('cropTo restrictTo'),
    FontData: { async blob(s) { return new Blob([N.localFont(s.postscriptName)], { type: 'application/octet-stream' }); } },
  });
  out.viewport = Viewport(); out.styleMedia = StyleMedia();
  out.queryLocalFonts = async (options) => {
    const how = "Failed to execute 'queryLocalFonts' on 'Window'";
    const { postscriptNames: only } = read(options, 'QueryOptions', [['postscriptNames', (l) => sequence(l).map(str)]]);
    if (!active()) throw error('InvalidStateError', `${how}: The execution context is not valid.`);
    if (!N.allows('local-fonts')) throw error('SecurityError', `${how}: Access to the feature "local-fonts" is disallowed by Permissions Policy.`);
    if (global.document.hidden) throw error('SecurityError', 'Page needs to be visible.');
    if (consent['local-fonts'] === 'prompt' && N.activation() < 2) throw error('SecurityError', 'User activation is required to request permission.');
    if (!await askFor(['local-fonts'], 'wants to see the fonts that are installed on your computer')) throw error('NotAllowedError', 'Permission not granted.');
    const l = N.localFonts(), all = [];
    for (let i = 0; i < l.length; i += 4) if (!only || only.includes(l[i])) all.push(FontData({ postscriptName: l[i], fullName: l[i + 1], family: l[i + 2], style: l[i + 3] }));
    return all;
  };
  event('MediaStreamEvent', [['stream', orNull(any), null]]);
  const Before = event('BeforeInstallPromptEvent', [['platforms', (l) => frozen(sequence(l).map(str)), frozen([])]]);
  extend(Before.prototype, { get userChoice() { if (!(this instanceof Before)) throw new TypeError('Illegal invocation'); return new Promise(() => {}); }, prompt() { return this instanceof Before ? Promise.reject(error('InvalidStateError', "Failed to execute 'prompt' on 'BeforeInstallPromptEvent': The prompt() method may only be called once.")) : Promise.reject(new TypeError('Illegal invocation')); } });
}
if (!global.isSecureContext) for (const n of Object.getOwnPropertyNames(global)) if (!before.has(n) && !OPEN.includes(n)) delete global[n];
return out;
})
