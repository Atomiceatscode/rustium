(function (N, global, T) {
'use strict';
// WebRTC (https://w3c.github.io/webrtc-pc/): connections between pages. What
// they agree on is written as SDP here (RFC 8829); packets, keys and codecs are
// the work of threads (see `rtc.rs` and the crate `rustium-rtc`).
const { Object, Reflect, Map, WeakMap, Set, TypeError, RangeError, SyntaxError, Promise, Math, Number, Array, Symbol, String, JSON, Date, Uint8Array, DataView, setTimeout, setInterval, clearInterval, clearTimeout, extend, error, need, dictionary, call,
  isView, viewBytes, blobBytes, Blob, copies, moves, captureSinks, sequence, pairs, uuid, consent, performance, Event, EventTarget, DOMException, trackOf, makeTrack, watchTrack, endTrack, muteTrack, newMediaStream, putTrack, dropTrack, streamLists, tellFrame, secret, parseInt, expose, isCapturing: capturing } = T;
const { shapes, read, among, str, flag, any, dbl, uint, REQUIRED, event } = T.makers();
const through = T.through(), { newChannel, happen } = through, out = { RTCDataChannel: through.RTCDataChannel }, how = {}, callable = (f) => typeof f === 'function';
const task = (f) => setTimeout(f, 0), epoch = () => performance.timeOrigin + performance.now();
const closed = (what) => error('InvalidStateError', `${what ? `${what}: ` : ''}The RTCPeerConnection's signalingState is 'closed'.`);
const whole = (least, most, kind) => (v) => {
  v = Number(v);
  if (v - v !== 0 || (v = Math.trunc(v) + 0) < least || v > most) throw new TypeError(`Value is outside the '${kind}' value range.`);
  return v;
};
const octet = whole(0, 255, 'octet'), ushort = whole(0, 65535, 'unsigned short');
const inst = (name, get) => (v) => { if (!get().is(v)) throw new TypeError(`Failed to convert value to '${name}'.`); return v; };
const isTrack = (v) => { try { trackOf(v); return true; } catch { return false; } };
const track = (v) => { if (!isTrack(v)) throw new TypeError("Failed to convert value to 'MediaStreamTrack'."); return v; };
const stream = (v) => { if (v === null || typeof v !== 'object' || !streamLists.has(v)) throw new TypeError("Failed to convert value to 'MediaStream'."); return v; };
const listOf = (to, what) => (v) => sequence(v, what).map(to);
const freeze = Object.freeze;
const randomNumber = () => parseInt(uuid().slice(0, 8), 16) || 1;

// ---- errors and events ---------------------------------------------------

const DETAILS = among(['data-channel-failure', 'dtls-failure', 'fingerprint-failure', 'sctp-failure', 'sdp-syntax-error', 'hardware-encoder-not-available', 'hardware-encoder-error'], 'RTCErrorDetailType');
const long = (v) => v | 0;
how.RTCError = {
  new(init, message = '') {
    const d = read(init, 'RTCErrorInit', [['errorDetail', DETAILS, REQUIRED], ['httpRequestStatusCode', long, null], ['receivedAlert', uint, null], ['sctpCauseCode', long, null], ['sdpLineNumber', long, null], ['sentAlert', uint, null]]);
    return { ...d, message: `${message}` };
  },
  up: (s) => [s.message, 'OperationError'],
};
Object.assign(out, shapes('RTCError : DOMException | new(1 errorDetail sdpLineNumber sctpCauseCode receivedAlert sentAlert httpRequestStatusCode', how));
const newError = (errorDetail, message, more = {}) => out.RTCError({ errorDetail, message, httpRequestStatusCode: null, receivedAlert: null, sctpCauseCode: null, sdpLineNumber: null, sentAlert: null, ...more });

const LINE = [['candidate', str, ''], ['sdpMLineIndex', (v) => v === null ? null : v & 0xffff, null], ['sdpMid', (v) => v === null ? null : `${v}`, null], ['usernameFragment', (v) => v === null ? null : `${v}`, null]];
const MORE = [...LINE.slice(0, 1), ['relayProtocol', (v) => v === null ? null : among(['udp', 'tcp', 'dtls', 'tls'], 'RTCIceServerTransportProtocol')(v), null], ...LINE.slice(1), ['url', (v) => v === null ? null : `${v}`, null]];
/** What the line of a candidate says (RFC 8839 §5.1). */
function candidate(d, own = false) {
  const s = { ...d, foundation: null, component: null, priority: null, address: null, protocol: null, port: null, type: null, tcpType: null, relatedAddress: null, relatedPort: null, relayProtocol: d.relayProtocol ?? null, url: d.url ?? null };
  const m = /^candidate:([a-z0-9+/]{1,32}) (\d{1,3}) (udp|tcp) (\d{1,10}) (\S+) (\d{1,5}) typ (host|srflx|prflx|relay)((?: \S+ \S+)*) *$/i.exec(d.candidate);
  if (!m || !(m[2] >= 1 && m[2] <= 256) || !(m[4] >= 1 && m[4] <= 2147483647) || m[6] > 65535) return s;
  const rest = m[8].trim(), near = /^raddr \S+ rport \d{1,5}(?= |$)/.exec(rest), tcp = (near ? rest.slice(near[0].length).trim() : rest).match(/^tcptype (active|passive|so)(?= |$)/i);
  if (!own && (/^(?:raddr|rport) /.test(rest) !== !!near || m[7].toLowerCase() !== 'host' && !near || /^tcp$/i.test(m[3]) && !tcp && !/^relay$/i.test(m[7]))) return s;
  [s.foundation, s.component, s.protocol, s.priority, s.address, s.port, s.type] = [m[1], m[2] === '2' ? 'rtcp' : 'rtp', m[3].toLowerCase(), Number(m[4]), m[5], Number(m[6]), m[7].toLowerCase()];
  const l = rest.split(' ');
  for (let i = 0; i + 1 < l.length; i += 2) {
    if (l[i] === 'raddr') s.relatedAddress = l[i + 1];
    if (l[i] === 'rport') s.relatedPort = Number(l[i + 1]);
    if (l[i] === 'tcptype') s.tcpType = l[i + 1].toLowerCase();
  }
  return s;
}
how.RTCIceCandidate = {
  new(init = undefined) {
    const d = read(init, 'RTCIceCandidateInit', MORE);
    if (d.sdpMid === null && d.sdpMLineIndex === null) throw new TypeError("Failed to construct 'RTCIceCandidate': sdpMid and sdpMLineIndex are both null.");
    return candidate(d);
  },
  toJSON(s) { return { candidate: s.candidate, sdpMid: s.sdpMid, sdpMLineIndex: s.sdpMLineIndex, usernameFragment: s.usernameFragment }; },
};
const SDP_TYPE = among(['offer', 'pranswer', 'answer', 'rollback'], 'RTCSdpType');
how.RTCSessionDescription = {
  new(init) { return read(init, 'RTCSessionDescriptionInit', [['sdp', str, ''], ['type', SDP_TYPE, REQUIRED]]); },
  toJSON(s) { return { type: s.type, sdp: s.sdp }; },
};
how.RTCCertificate = { getFingerprints: (s) => [{ algorithm: 'sha-256', value: s.print.toLowerCase() }] };
Object.assign(out, shapes(`
RTCIceCandidate | new(0 candidate sdpMid sdpMLineIndex foundation component priority address protocol port type tcpType relatedAddress relatedPort usernameFragment relayProtocol url toJSON(
RTCSessionDescription | new(1 type sdp toJSON(
RTCCertificate | expires getFingerprints(
`, how));
copies('RTCCertificate', out.RTCCertificate.is, (o, put) => { const { expires, print, bytes, key } = out.RTCCertificate.of(o); put({ expires, print, bytes, key }); }, (get) => out.RTCCertificate(get()));
const orNull = (to) => (v) => v === null || v === undefined ? null : to(v);
event('RTCErrorEvent', [['error', inst('RTCError', () => out.RTCError), REQUIRED]]);
event('RTCPeerConnectionIceEvent', [['candidate', orNull(inst('RTCIceCandidate', () => out.RTCIceCandidate)), null], ['url', orNull(str), null]]);
event('RTCPeerConnectionIceErrorEvent', [['address', orNull(str), null], ['errorCode', ushort, REQUIRED], ['errorText', str, ''], ['port', orNull(ushort), null], ['url', str, '']]);
event('RTCDataChannelEvent', [['channel', inst('RTCDataChannel', () => out.RTCDataChannel), REQUIRED]]);
event('RTCTrackEvent', [['receiver', inst('RTCRtpReceiver', () => out.RTCRtpReceiver), REQUIRED], ['streams', (v) => freeze(listOf(stream, 'streams')(v)), freeze([])], ['track', track, REQUIRED], ['transceiver', inst('RTCRtpTransceiver', () => out.RTCRtpTransceiver), REQUIRED]]);
event('RTCDTMFToneChangeEvent', [['tone', str, '']]);
/** Fires an event of one of those classes. */
const fire = (o, name, type, init) => N.fire(o, new global[name](type, init));

// ---- codecs --------------------------------------------------------------

const RTX = 90000, AUDIO = [
  { pt: 111, name: 'opus', clock: 48000, channels: 2, fmtp: 'minptime=10;useinbandfec=1' }, { pt: 0, name: 'PCMU', clock: 8000, channels: 1 }, { pt: 8, name: 'PCMA', clock: 8000, channels: 1 },
  { pt: 13, name: 'CN', clock: 8000, channels: 1 }, { pt: 110, name: 'telephone-event', clock: 48000, channels: 1 }, { pt: 126, name: 'telephone-event', clock: 8000, channels: 1 }];
const h264 = (pt, profile, mode) => ({ pt, name: 'H264', clock: 90000, fmtp: `level-asymmetry-allowed=1;packetization-mode=${mode};profile-level-id=${profile}` });
const VIDEO = [];
for (const [c, again] of [[{ pt: 96, name: 'VP8', clock: 90000 }, 97], [h264(103, '42001f', 1), 104], [h264(107, '42001f', 0), 108], [h264(109, '42e01f', 1), 114], [h264(115, '42e01f', 0), 116], [h264(117, '4d001f', 1), 118], [h264(39, '4d001f', 0), 40],
  [{ pt: 45, name: 'AV1', clock: 90000, fmtp: 'level-idx=5;profile=0;tier=0' }, 46], [{ pt: 98, name: 'VP9', clock: 90000, fmtp: 'profile-id=0', seen: true }, 99]]) VIDEO.push(c, { pt: again, name: 'rtx', clock: RTX, of: c, seen: c.seen });
const params = (f) => { const o = {}; for (const p of (f ?? '').split(';')) { const i = p.indexOf('='); if (i > 0) o[p.slice(0, i).trim().toLowerCase()] = p.slice(i + 1).trim(); } return o; };
/** What makes a codec the same for both sides. */
function keyOf(c) {
  const n = c.name.toUpperCase(), p = params(c.fmtp);
  if (n === 'RTX') return `RTX:${c.of ? keyOf(c.of) : ''}`;
  const more = n === 'H264' ? `${p['packetization-mode'] ?? 0}/${(p['profile-level-id'] ?? '420010').slice(0, 4).toLowerCase()}` : n === 'VP9' ? p['profile-id'] ?? '0' : n === 'AV1' ? p.profile ?? '0' : '';
  return `${n}/${c.clock}/${c.channels || 1}/${more}`;
}
for (const c of [...AUDIO, ...VIDEO]) c.key = keyOf(c);
const tableOf = (kind) => kind === 'audio' ? AUDIO : VIDEO;
const isMedia = (c) => !/^(RTX|CN|TELEPHONE-EVENT|RED|ULPFEC|FLEXFEC-03)$/i.test(c.name);
/** A codec as pages see it. */
const shown = (kind, c, pt) => ({ ...(pt === undefined ? {} : { payloadType: pt }), mimeType: `${kind}/${c.name}`, clockRate: c.clock, ...(kind === 'audio' ? { channels: c.channels || 1 } : {}), ...(c.fmtp ? { sdpFmtpLine: c.fmtp } : {}) });
const LEVEL = 'urn:ietf:params:rtp-hdrext:ssrc-audio-level', MID = 'urn:ietf:params:rtp-hdrext:sdes:mid', RID = 'urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id', RRID = 'urn:ietf:params:rtp-hdrext:sdes:repaired-rtp-stream-id';
const EXTENSIONS = { audio: [[LEVEL, 1], [MID, 4]], video: [[MID, 4], [RID, 10], [RRID, 11]] };
function capabilities(kind, sends) {
  kind = `${kind}`;
  if (kind !== 'audio' && kind !== 'video') return null;
  const codecs = tableOf(kind).filter((c) => c.name !== 'rtx' && !(sends && c.seen)).map((c) => shown(kind, c));
  if (kind === 'video') codecs.splice(1, 0, { mimeType: 'video/rtx', clockRate: 90000 });
  return { codecs, headerExtensions: EXTENSIONS[kind].map(([uri]) => ({ uri, direction: 'sendrecv' })) };
}

// ---- SDP -----------------------------------------------------------------

/** Reads a description into the lines of the session and those of each kind of
 * media. Whoever made it may have changed it, so all has to be looked at. */
function parse(sdp) {
  const fail = (n, text) => { throw newError('sdp-syntax-error', `Failed to parse SessionDescription. ${text}`, { sdpLineNumber: n + 1 }); };
  const lines = sdp.split(/\r\n|\n|\r/);
  if (lines.at(-1) === '') lines.pop();
  if (!lines.length || lines[0] !== 'v=0') fail(0, `${lines[0] ?? ''} Expect line: v=`);
  const d = { head: [], media: [] };
  let at = null;
  lines.forEach((l, i) => {
    if (!/^[a-z]=/.test(l)) fail(i, `${l} Invalid SDP line.`);
    if (l[0] === 'm') {
      const m = /^m=(\S+) (\d+)(?:\/\d+)? (\S+) (.+?) *$/.exec(l);
      if (!m) fail(i, `${l} Expects at least 4 fields.`);
      d.media.push(at = { kind: m[1], port: Number(m[2]), proto: m[3], formats: m[4].split(/ +/), lines: [], from: i });
      return;
    }
    const a = /^a=(fingerprint|setup|rtpmap|ssrc|ice-ufrag|ice-pwd|candidate):(.*)$/.exec(l);
    if (a) {
      const v = a[2];
      if (a[1] === 'fingerprint' && !/^\S+ +[0-9a-f]{2}(:[0-9a-f]{2})*$/i.test(v)) fail(i, `${l} Failed to create fingerprint from the digest.`);
      if (a[1] === 'rtpmap' && !/^\d+ [^/ ]+\/\d+/.test(v)) fail(i, `${l} Expects at least 2 fields.`);
      if (a[1] === 'setup' && !/^(active|passive|actpass|holdconn)$/.test(v)) fail(i, `${l} Invalid setup.`);
      if (a[1] === 'ssrc' && !/^\d+( .+)?$/.test(v)) fail(i, `${l} Invalid ssrc.`);
    }
    (at?.lines ?? d.head).push(l);
  });
  if (!d.head.some((l) => l.startsWith('o='))) fail(1, `${lines[1] ?? ''} Expect line: o=`);
  if (!d.head.some((l) => l.startsWith('s='))) fail(2, `${lines[2] ?? ''} Expect line: s=`);
  if (!d.head.some((l) => l.startsWith('t='))) fail(3, `${lines[3] ?? ''} Expect line: t=`);
  return d;
}
const all = (l, name) => { const p = `a=${name}:`, o = []; for (const x of l) if (x.startsWith(p)) o.push(x.slice(p.length)); return o; };
const has = (l, name) => l.includes(`a=${name}`);
const DIRECTIONS = ['sendrecv', 'sendonly', 'recvonly', 'inactive'];
const sends = (d) => d === 'sendrecv' || d === 'sendonly', hears = (d) => d === 'sendrecv' || d === 'recvonly';
const turned = (d) => d === 'sendonly' ? 'recvonly' : d === 'recvonly' ? 'sendonly' : d;
const direction = (s, r) => s ? r ? 'sendrecv' : 'sendonly' : r ? 'recvonly' : 'inactive';
const both = (a, b) => direction(sends(a) && sends(b), hears(a) && hears(b));
/** What the lines of a section mean. */
function meaning(d, m) {
  if (m.is) return m.is;
  const own = (n) => all(m.lines, n)[0] ?? all(d.head, n)[0], codecs = [];
  const maps = new Map(all(m.lines, 'rtpmap').map((l) => { const [pt, c] = l.split(/ +/), [name, clock, channels] = c.split('/'); return [Number(pt), { name, clock: Number(clock), channels: Number(channels) || (m.kind === 'audio' ? 1 : 0) }]; }));
  const fmtps = new Map(all(m.lines, 'fmtp').map((l) => { const i = l.indexOf(' '); return [Number(l.slice(0, i)), l.slice(i + 1).trim()]; }));
  for (const [pt, name] of [[0, 'PCMU'], [8, 'PCMA'], [13, 'CN'], [9, 'G722']]) if (!maps.has(pt)) maps.set(pt, { name, clock: 8000, channels: 1 });
  if (m.kind === 'audio' || m.kind === 'video') for (const f of m.formats) { const c = maps.get(Number(f)); if (c) codecs.push({ ...c, pt: Number(f), fmtp: fmtps.get(Number(f)), fb: all(m.lines, 'rtcp-fb').filter((l) => l.startsWith(`${f} `) || l.startsWith('* ')).map((l) => l.slice(l.indexOf(' ') + 1)) }); }
  for (const c of codecs) if (/^rtx$/i.test(c.name)) c.of = codecs.find((o) => o.pt === Number(params(c.fmtp).apt));
  for (const c of codecs) c.key = keyOf(c);
  const streams = all(m.lines, 'msid').map((l) => l.split(/ +/)), groups = all(m.lines, 'ssrc-group').map((l) => l.split(/ +/)), ssrcs = [...new Set(all(m.lines, 'ssrc').map((l) => Number(l.split(' ')[0])))];
  if (!streams.length) for (const l of all(m.lines, 'ssrc')) { const x = /^\d+ msid:(\S+) (\S+)/.exec(l); if (x && !streams.some((s) => s[0] === x[1])) streams.push([x[1], x[2]]); }
  if (!streams.length && !has(m.lines, 'msid')) streams.push([d.unnamed ??= uuid(), undefined]);
  for (let i = streams.length; i--;) if (streams.findIndex((x) => x[0] === streams[i][0]) !== i) streams.splice(i, 1);
  return m.is = {
    kind: m.kind, mid: all(m.lines, 'mid')[0] ?? null, dir: DIRECTIONS.find((n) => has(m.lines, n)) ?? DIRECTIONS.find((n) => has(d.head, n)) ?? 'sendrecv',
    rejected: m.port === 0 && !has(m.lines, 'bundle-only'), ufrag: own('ice-ufrag'), password: own('ice-pwd'), prints: all(m.lines, 'fingerprint').concat(all(m.lines, 'fingerprint').length ? [] : all(d.head, 'fingerprint')).map((l) => l.split(/ +/)),
    setup: own('setup'), lite: has(d.head, 'ice-lite'), codecs, extensions: all(m.lines, 'extmap').map((l) => { const [id, uri] = l.split(/ +/), [n, dir] = id.split('/'); return { id: Number(n), uri, dir: dir ?? 'sendrecv' }; }),
    streams, groups, ssrcs, cname: /cname:(\S+)/.exec(all(m.lines, 'ssrc')[0] ?? '')?.[1], rids: all(m.lines, 'rid').map((l) => l.split(/ +/)), simulcast: all(m.lines, 'simulcast')[0], mux: has(m.lines, 'rtcp-mux'),
    candidates: all(m.lines, 'candidate'), port: Number(all(m.lines, 'sctp-port')[0] ?? /^(\d+)/.exec(all(m.lines, 'sctpmap')[0] ?? '')?.[1] ?? 5000), most: all(m.lines, 'max-message-size')[0], bits: Number(/^b=AS:(\d+)/m.exec(m.lines.join('\n'))?.[1] ?? 0) * 1000 || Number(/^b=TIAS:(\d+)/m.exec(m.lines.join('\n'))?.[1] ?? 0),
  };
}
const means = (d) => d.media.map((m) => meaning(d, m));
const groupOf = (d) => all(d.head, 'group').find((g) => g.startsWith('BUNDLE'))?.split(/ +/).slice(1) ?? null;
/** The text, with the candidates that are known by now. */
const write = (d) => [...d.head, ...d.media.flatMap((m) => [`m=${m.kind} ${m.port} ${m.proto} ${m.formats.join(' ')}`, ...m.lines, ...m.found ?? []])].join('\r\n') + '\r\n';

// ---- transports ----------------------------------------------------------

const newWay = (s) => {
  const w = { s, n: ++s.ways, mid: null, ufrag: uuid().slice(0, 4), password: uuid().replace(/-/g, '').slice(0, 24), next: null, gathered: false, ice: 'new', dtls: 'new', gather: 'new', locals: [], remotes: [], far: null, waits: [], pair: null, role: null, client: null, certificates: [], began: false, used: false, over: false };
  w.iceO = out.RTCIceTransport({ w }); w.dtlsO = out.RTCDtlsTransport({ w });
  s.all.push(w);
  return w;
};
const act = (s, w, ...rest) => N.rtcDo(s.id, w?.n ?? 0, ...rest);
const readPair = (p) => p && { local: p[0], remote: p[1] };
how.RTCIceTransport = {
  new: () => ({ w: { ice: 'new', gather: 'new', locals: [], remotes: [], role: null } }),
  role: ({ w }) => w.s && !w.far ? 'unknown' : w.role, state: ({ w }) => w.over ? 'closed' : w.ice, gatheringState: ({ w }) => w.gather, getLocalCandidates: ({ w }) => [...w.locals], getRemoteCandidates: ({ w }) => [...w.remotes], getSelectedCandidatePair: ({ w }) => w.pair && !w.over && w.ice !== 'new' ? w.pairO ??= out.RTCIceCandidatePair(readPair(w.pair)) : null,
  getLocalParameters: ({ w }) => w.gathered ? { usernameFragment: w.ufrag, password: w.password } : null, getRemoteParameters: ({ w }) => w.far ? { usernameFragment: w.far[0], password: w.far[1] } : null,
};
how.RTCDtlsTransport = { iceTransport: ({ w }) => w.iceO, state: ({ w }) => w.over ? 'closed' : w.dtls, getRemoteCertificates: ({ w }) => w.certificates.map((c) => new Uint8Array(c).slice().buffer) };
how.RTCSctpTransport = { transport: (s) => s.way.dtlsO };
Object.assign(out, shapes(`
RTCIceCandidatePair | local remote
RTCIceTransport : EventTarget | new(0 role state gatheringState getLocalCandidates( getRemoteCandidates( getSelectedCandidatePair( getLocalParameters( getRemoteParameters( onstatechange! ongatheringstatechange! onselectedcandidatepairchange!
RTCDtlsTransport : EventTarget | iceTransport state getRemoteCertificates( onstatechange! onerror!
RTCSctpTransport : EventTarget | transport state maxMessageSize maxChannels onstatechange!
`, how));

/** The transports that sections use now. */
const waysOf = (s) => { const l = new Set(); for (const x of s.lines) if (x.way && !x.off) l.add(x.way); return [...l]; };
/** Works out the states of the whole from those of the transports, and then
    tells of them after `first`, which sees them already. */
function updateStates(s, first) {
  if (s.closed) return first?.();
  const l = waysOf(s), any = (k, ...v) => l.some((w) => v.includes(w[k])), every = (k, ...v) => l.every((w) => v.includes(w[k]));
  const ice = any('ice', 'failed') ? 'failed' : any('ice', 'disconnected') ? 'disconnected' : !l.length || every('ice', 'new', 'closed') ? 'new' : any('ice', 'new', 'checking') ? 'checking' : every('ice', 'completed', 'closed') ? 'completed' : 'connected';
  const whole = any('ice', 'failed') || any('dtls', 'failed') ? 'failed' : any('ice', 'disconnected') ? 'disconnected' : !l.length || l.every((w) => ['new', 'closed'].includes(w.ice) && ['new', 'closed'].includes(w.dtls)) ? 'new'
    : any('ice', 'new', 'checking') || any('dtls', 'new', 'connecting') ? 'connecting' : 'connected';
  const newIce = ice !== s.iceConnectionState, newWhole = whole !== s.connectionState;
  s.iceConnectionState = ice; s.connectionState = whole;
  first?.();
  if (newIce && !s.closed) N.fire(s.o, 'iceconnectionstatechange');
  if (newWhole && !s.closed) N.fire(s.o, 'connectionstatechange');
}
function updateGathering(s) {
  if (s.closed) return;
  const l = waysOf(s), now = l.some((w) => w.gather === 'gathering') ? 'gathering' : l.length && l.every((w) => w.gather === 'complete') ? 'complete' : 'new';
  if (now === s.iceGatheringState) return;
  s.iceGatheringState = now;
  N.fire(s.o, 'icegatheringstatechange');
  if (now === 'complete' && !s.closed) fire(s.o, 'RTCPeerConnectionIceEvent', 'icecandidate', { candidate: null });
}
/** Servers as `rtcDo` wants them: address, host, port, name and password. */
const flatServers = (s) => s.config.iceServers.flatMap((v) => v.urls.flatMap((u) => { const p = serverOf(u); return p.scheme.endsWith('s') || p.tcp ? [] : [u, p.host, p.port, v.username ?? '', v.credential ?? '']; }));
function gather(s, w, ufrag, password) {
  if (w.over || w.gathered === ufrag) return;
  [w.gathered, w.locals] = [ufrag, []];
  act(s, w, 'gather', ufrag, password, s.config.iceTransportPolicy === 'relay', consent.camera !== 'granted' && consent.microphone !== 'granted', flatServers(s));
  w.gather = 'gathering';
  N.fire(w.iceO, 'gatheringstatechange');
  // Ways over TCP are not there.
  for (const v of s.config.iceServers) for (const u of v.urls) { const p = serverOf(u); if (p.scheme.endsWith('s') || p.tcp) task(() => { if (!s.closed) NEWS.error(s, w, /\?/.test(u) ? u : `${u}?transport=tcp`, 701, 'TCP connections to servers are not supported.'); }); }
}

// ---- configuration -------------------------------------------------------

function serverOf(url) {
  const bad = () => error('SyntaxError', `'${url}' is not a valid stun or turn URL.`), m = /^(stuns?|turns?):([^?]*)(\?.*)?$/i.exec(url);
  if (!m) throw bad();
  const scheme = m[1].toLowerCase(), h = /^(\[[0-9a-f:.]+\]|[^:[\]/#@?\\\s]+)(?::(\d+))?$/i.exec(m[2]);
  if (!h || h[2] !== undefined && (Number(h[2]) > 65535 || Number(h[2]) === 0)) throw bad();
  if (m[3] !== undefined && (scheme.startsWith('stun') || !/^\?transport=(udp|tcp)$/i.test(m[3]))) throw bad();
  return { scheme, host: h[1].replace(/[[\]]/g, ''), port: h[2] ?? (scheme.endsWith('s') ? '5349' : '3478'), tcp: /tcp$/i.test(m[3] ?? '') };
}
function readServer(v) {
  const d = read(v, 'RTCIceServer', [['credential', str], ['urls', (u) => u !== null && typeof u === 'object' ? sequence(u, 'urls').map((x) => `${x}`) : [`${u}`], REQUIRED], ['username', str]]);
  if (!d.urls.length) throw error('SyntaxError', 'ICE server parsing failed: Empty uri.');
  for (const u of d.urls) {
    const { scheme } = serverOf(u);
    if (scheme.startsWith('turn') && !(d.username && d.credential)) throw error('InvalidAccessError', 'Both username and credential are required when the URL scheme is "turn" or "turns".');
    if (scheme.startsWith('turn') && d.username.length > 509) throw error('InvalidAccessError', 'The username is too long.');
  }
  return d;
}
const CONFIG = [['alwaysNegotiateDataChannels', flag, false], ['bundlePolicy', among(['balanced', 'max-compat', 'max-bundle'], 'RTCBundlePolicy'), 'balanced'], ['certificates', (v) => listOf(inst('RTCCertificate', () => out.RTCCertificate), 'certificates')(v)], ['encodedInsertableStreams', flag, false], ['iceCandidatePoolSize', octet, 0], ['iceServers', listOf(readServer, 'iceServers')],
  ['iceTransportPolicy', among(['relay', 'all'], 'RTCIceTransportPolicy'), 'all'], ['rtcpMuxPolicy', among(['require'], 'RTCRtcpMuxPolicy'), 'require']];
function readConfig(v) {
  const c = read(v, 'RTCConfiguration', CONFIG);
  c.iceServers ??= []; c.certificates ??= [];
  for (const x of c.certificates) if (out.RTCCertificate.of(x).expires < Date.now()) throw error('InvalidAccessError', 'Expired certificate(s).');
  return c;
}
/** A certificate that is good for some milliseconds. */
function certificate(lasts) {
  const end = Date.now() + Math.min(lasts, 31536e6), [bytes, key, print] = N.rtcCertificate(Math.floor(end / 1000));
  return out.RTCCertificate({ expires: Math.floor(end / 1000) * 1000, bytes: new Uint8Array(bytes), key: new Uint8Array(key), print });
}

// ---- the connection ------------------------------------------------------

const how1 = how.RTCPeerConnection = {
  new(configuration = undefined) {
    const config = readConfig(configuration);
    if (!N.isActive()) throw error('InvalidStateError', 'The document is not fully active.');
    return { config, id: 0, ways: 0, all: [], lines: [], transceivers: [], channels: new Map(), fresh: [], chain: [], signalingState: 'stable', iceGatheringState: 'new', iceConnectionState: 'new', connectionState: 'new', closed: false, needs: false, later: false, restart: null,
      currentLocal: null, currentRemote: null, pendingLocal: null, pendingRemote: null, offered: null, answered: null, saved: null, sctp: null, group: null, mids: 0, cname: uuid().replace(/-/g, '').slice(0, 16), session: `${Math.floor(Math.random() * 9e15)}`, version: 1, streams: new Map(), pts: new Map(), exts: new Map(), asks: new Map(), ask: 0, offerer: null, ears: new Map(), senders: new Map(), certificate: null };
  },
  born(o, s) {
    s.o = o;
    s.id = N.rtcNew();
    captureSinks.set(s.id, () => { const n = N.rtcTake(s.id); if (n && (!s.closed || n[1] === 'stats')) NEWS[n[1]]?.(s, s.all[n[0] - 1], ...n.slice(2)); });
  },
  localDescription: (s) => shownDescription(s, s.pendingLocal ?? s.currentLocal), currentLocalDescription: (s) => shownDescription(s, s.currentLocal), pendingLocalDescription: (s) => shownDescription(s, s.pendingLocal),
  remoteDescription: (s) => shownDescription(s, s.pendingRemote ?? s.currentRemote), currentRemoteDescription: (s) => shownDescription(s, s.currentRemote), pendingRemoteDescription: (s) => shownDescription(s, s.pendingRemote),
  canTrickleIceCandidates: (s) => { const d = s.pendingRemote ?? s.currentRemote; return d ? all(d.d.head, 'ice-options').concat(...d.d.media.map((m) => all(m.lines, 'ice-options'))).some((l) => l.split(/ +/).includes('trickle')) : null; },
  sctp: (s) => s.sctp?.o ?? null,
  getConfiguration: (s) => ({ alwaysNegotiateDataChannels: s.config.alwaysNegotiateDataChannels, bundlePolicy: s.config.bundlePolicy, certificates: [...s.config.certificates], encodedInsertableStreams: s.config.encodedInsertableStreams, iceCandidatePoolSize: s.config.iceCandidatePoolSize, iceServers: s.config.iceServers.map((v) => ({ ...v, urls: [...v.urls] })), iceTransportPolicy: s.config.iceTransportPolicy, rtcpMuxPolicy: 'require' }),
  setConfiguration(s, configuration = undefined) {
    if (s.closed) throw closed("Failed to execute 'setConfiguration' on 'RTCPeerConnection'");
    const c = readConfig(configuration), bad = (w) => error('InvalidModificationError', `Failed to execute 'setConfiguration' on 'RTCPeerConnection': Attempted to modify the PeerConnection's configuration in an unsupported way (${w}).`);
    const given = dictionary(configuration, 'RTCConfiguration').certificates !== undefined;
    if (given && (c.certificates.length !== s.config.certificates.length || c.certificates.some((x, i) => x !== s.config.certificates[i]))) throw bad('certificates');
    if (c.bundlePolicy !== s.config.bundlePolicy) throw bad('bundlePolicy');
    if (c.alwaysNegotiateDataChannels !== s.config.alwaysNegotiateDataChannels) throw bad('alwaysNegotiateDataChannels');
    if (c.iceCandidatePoolSize !== s.config.iceCandidatePoolSize && (s.currentLocal || s.pendingLocal)) throw bad('iceCandidatePoolSize');
    s.config = { ...c, certificates: s.config.certificates };
  },
  restartIce(s) { if (s.closed || !s.currentLocal && !s.pendingLocal) return; s.restart = new Map(waysOf(s).map((w) => [w, w.ufrag])); updateNeeds(s); },
  close(s) { close(s); },
  createOffer(s, a = undefined, b = undefined, c = undefined) {
    if (callable(a) || a === null && callable(b)) return old(how1.createOffer(s, c), a, b);
    const d = read(a, 'RTCOfferOptions', [['iceRestart', flag, false], ['offerToReceiveAudio', flag], ['offerToReceiveVideo', flag], ['voiceActivityDetection', flag, true]]);
    if (s.closed) throw closed("Failed to execute 'createOffer' on 'RTCPeerConnection'");
    return chain(s, async () => {
      if (s.signalingState !== 'stable' && s.signalingState !== 'have-local-offer') throw error('InvalidStateError', `Failed to execute 'createOffer' on 'RTCPeerConnection': Called in wrong signalingState: ${s.signalingState}`);
      await later(s);
      for (const [kind, on] of [['audio', d.offerToReceiveAudio], ['video', d.offerToReceiveVideo]]) {
        if (on === undefined) continue;
        const l = s.transceivers.filter((t) => !t.stopping && t.kind === kind);
        if (!on) for (const t of l) { if (hears(t.direction)) t.direction = direction(sends(t.direction), false); }
        else if (!l.some((t) => hears(t.direction))) { if (l.length) l[0].direction = 'sendrecv'; else newTransceiver(s, kind, null, { direction: 'recvonly' }); }
      }
      s.offered = makeOffer(s, d.iceRestart);
      return { type: 'offer', sdp: s.offered.sdp };
    });
  },
  createAnswer(s, a = undefined, b = undefined) {
    if (callable(a) || a === null && callable(b)) return old(how1.createAnswer(s), a, b);
    if (s.closed) throw closed("Failed to execute 'createAnswer' on 'RTCPeerConnection'");
    return chain(s, async () => {
      if (s.signalingState !== 'have-remote-offer' && s.signalingState !== 'have-local-pranswer') throw error('InvalidStateError', "Failed to execute 'createAnswer' on 'RTCPeerConnection': PeerConnection cannot create an answer in a state other than have-remote-offer or have-local-pranswer.");
      await later(s);
      s.answered = makeAnswer(s);
      return { type: 'answer', sdp: s.answered.sdp };
    });
  },
  setLocalDescription(s, a = undefined, b = undefined, c = undefined) {
    if (callable(b) || callable(c)) return old(how1.setLocalDescription(s, a), b, c);
    const d = read(a, 'RTCLocalSessionDescriptionInit', [['sdp', str, ''], ['type', SDP_TYPE]]);
    if (s.closed) throw closed("Failed to execute 'setLocalDescription' on 'RTCPeerConnection'");
    return chain(s, async () => {
      const type = d.type ?? (s.signalingState === 'stable' || s.signalingState === 'have-local-offer' || s.signalingState === 'have-remote-pranswer' ? 'offer' : 'answer');
      checkState(s, type, false);
      let sdp = d.sdp;
      if (type !== 'rollback' && sdp === '') {
        const last = type === 'offer' ? s.offered : s.answered;
        if (last) ({ sdp } = last);
        else { await later(s); ({ sdp } = type === 'offer' ? s.offered = makeOffer(s, false) : s.answered = makeAnswer(s)); }
      }
      return apply(s, type, sdp, false);
    });
  },
  setRemoteDescription(s, a = undefined, b = undefined, c = undefined) {
    if (callable(b) || callable(c)) return old(how1.setRemoteDescription(s, a), b, c);
    if (a === undefined) throw new TypeError("Failed to execute 'setRemoteDescription' on 'RTCPeerConnection': 1 argument required, but only 0 present.");
    const d = read(a, 'RTCSessionDescriptionInit', [['sdp', str, ''], ['type', SDP_TYPE, REQUIRED]]);
    if (s.closed) throw closed("Failed to execute 'setRemoteDescription' on 'RTCPeerConnection'");
    return chain(s, async () => {
      if (d.type === 'offer' && s.signalingState === 'have-local-offer') {
        await apply(s, 'rollback', '', false);
      }
      checkState(s, d.type, true);
      return apply(s, d.type, d.sdp, true);
    });
  },
  addIceCandidate(s, a = undefined, b = undefined, c = undefined) {
    if (callable(b) || callable(c)) return old(how1.addIceCandidate(s, a), b, c);
    const d = out.RTCIceCandidate.is(a) ? { ...how.RTCIceCandidate.toJSON(out.RTCIceCandidate.of(a)) } : read(a, 'RTCIceCandidateInit', LINE);
    if (d.candidate !== '' && d.sdpMid === null && d.sdpMLineIndex === null) throw new TypeError("Failed to execute 'addIceCandidate' on 'RTCPeerConnection': Candidate missing values for both sdpMid and sdpMLineIndex");
    if (s.closed) throw closed("Failed to execute 'addIceCandidate' on 'RTCPeerConnection'");
    return chain(s, () => addCandidate(s, d));
  },
  getSenders: (s) => s.transceivers.filter((t) => !t.stopped).map((t) => t.sender.o), getReceivers: (s) => s.transceivers.filter((t) => !t.stopped).map((t) => t.receiver.o), getTransceivers: (s) => s.transceivers.map((t) => t.o),
  addTrack(s, t, ...streams) {
    track(t); streams.forEach(stream);
    if (s.closed) throw closed("Failed to execute 'addTrack' on 'RTCPeerConnection'");
    if (s.transceivers.some((x) => !x.stopped && x.sender.track === t)) throw error('InvalidAccessError', "Failed to execute 'addTrack' on 'RTCPeerConnection': A sender already exists for the track.");
    const ids = streamIds(streams), found = s.transceivers.find((x) => !x.stopping && x.kind === t.kind && x.sender.track === null && !x.sent);
    if (found) {
      setTrack(found.sender, t); found.sender.streams = ids;
      found.direction = direction(true, hears(found.direction));
      updateNeeds(s);
      return found.sender.o;
    }
    const x = newTransceiver(s, t.kind, t, { direction: 'sendrecv', streams: ids });
    x.added = true;
    updateNeeds(s);
    return x.sender.o;
  },
  removeTrack(s, sender) {
    inst('RTCRtpSender', () => out.RTCRtpSender)(sender);
    const x = out.RTCRtpSender.of(sender);
    if (s.closed) throw closed("Failed to execute 'removeTrack' on 'RTCPeerConnection'");
    if (x.s !== s) throw error('InvalidAccessError', "Failed to execute 'removeTrack' on 'RTCPeerConnection': The sender was not created by this peer connection.");
    if (x.t.stopping || x.track === null) return;
    setTrack(x, null);
    x.t.direction = direction(false, hears(x.t.direction));
    updateNeeds(s);
  },
  addTransceiver(s, what, init = undefined) {
    const t = isTrack(what) ? what : null, kind = t ? t.kind : `${what}`;
    if (kind !== 'audio' && kind !== 'video') throw new TypeError("Failed to execute 'addTransceiver' on 'RTCPeerConnection': The argument provided as parameter 1 is not a valid MediaStreamTrack kind ('audio' or 'video').");
    const d = read(init, 'RTCRtpTransceiverInit', [['direction', among([...DIRECTIONS, 'stopped'], 'RTCRtpTransceiverDirection'), 'sendrecv'], ['sendEncodings', listOf(readEncoding, 'sendEncodings'), []], ['streams', listOf(stream, 'streams'), []]]);
    if (d.direction === 'stopped') throw new TypeError("Failed to execute 'addTransceiver' on 'RTCPeerConnection': direction 'stopped' is not allowed.");
    d.sendEncodings = checkEncodings(kind, d.sendEncodings, true);
    if (s.closed) throw closed("Failed to execute 'addTransceiver' on 'RTCPeerConnection'");
    const x = newTransceiver(s, kind, t, { direction: d.direction, streams: streamIds(d.streams), encodings: d.sendEncodings });
    updateNeeds(s);
    return x.o;
  },
  createDataChannel(s, label, init = undefined) { return createChannel(s, label, init); },
  getStats(s, selector = undefined) {
    selector ??= null;
    if (selector !== null) {
      track(selector);
      const l = s.transceivers.flatMap((t) => [t.sender, t.receiver]).filter((x) => x.track === selector);
      if (l.length !== 1) throw error('InvalidAccessError', "Failed to execute 'getStats' on 'RTCPeerConnection': There is no sender or receiver for the track, or more than one.");
      return stats(s, l[0]);
    }
    return stats(s, null);
  },
  // What there was before transceivers.
  addStream(s, m) { stream(m); for (const t of m.getTracks()) if (!s.transceivers.some((x) => x.sender.track === t)) how1.addTrack(s, t, m); (s.given ??= new Set()).add(m); },
  removeStream(s, m) { stream(m); for (const t of s.transceivers) if (t.sender.track && m.getTracks().includes(t.sender.track)) how1.removeTrack(s, t.sender.o); s.given?.delete(m); },
  getLocalStreams: (s) => [...s.given ?? []], getRemoteStreams: (s) => [...s.streams.values()].filter((m) => m.getTracks().length),
  generateCertificate(_, algorithm, ...rest) {
    const o = typeof algorithm === 'object' && algorithm !== null ? algorithm : null, name = `${o ? o.name : algorithm}`.toUpperCase();
    if (o && o.name === undefined) throw new TypeError("Failed to execute 'generateCertificate' on 'RTCPeerConnection': Algorithm: name: Missing or not a string");
    let lasts = 2592e6;
    if (o && o.expires !== undefined) lasts = whole(0, Number.MAX_SAFE_INTEGER, 'unsigned long long')(o.expires);
    if (name === 'ECDSA') {
      if (!o || o.namedCurve === undefined) throw new TypeError("Failed to execute 'generateCertificate' on 'RTCPeerConnection': EcKeyGenParams: namedCurve: Missing or not a string");
      if (`${o.namedCurve}` !== 'P-256') throw error('NotSupportedError', "Failed to execute 'generateCertificate' on 'RTCPeerConnection': The 1st argument provided is an AlgorithmIdentifier with a supported algorithm name, but the parameters are not supported.");
    } else if (name === 'RSASSA-PKCS1-V1_5') {
      if (!o || o.modulusLength === undefined || o.publicExponent === undefined || o.hash === undefined) throw new TypeError("Failed to execute 'generateCertificate' on 'RTCPeerConnection': RsaHashedKeyGenParams: a required member is missing");
      const e = [...new Uint8Array(o.publicExponent)].reduce((a, b) => a * 256 + b, 0), hash = `${typeof o.hash === 'object' ? o.hash.name : o.hash}`.toUpperCase();
      if (e !== 65537 || !(o.modulusLength >= 1024 && o.modulusLength <= 8192) || hash !== 'SHA-256') throw error('NotSupportedError', "Failed to execute 'generateCertificate' on 'RTCPeerConnection': The parameters are not supported.");
    } else throw error('NotSupportedError', "Failed to execute 'generateCertificate' on 'RTCPeerConnection': The 1st argument provided is an AlgorithmIdentifier, but the algorithm is not supported.");
    return new Promise((f) => task(() => f(certificate(lasts))));
  },
};
const streamIds = (l) => [...new Set(l.map((m) => m.id))];
const later = (s) => new Promise((f) => task(() => { if (!s.closed) f(); }));
/** The forms with callbacks, whose promise says nothing. */
function old(p, f, bad) { p.then((v) => { if (callable(f)) call(f, undefined, v); }, (e) => { if (callable(bad)) call(bad, undefined, e); }); return Promise.resolve(); }
function shownDescription(s, d) { return d ? d.o ??= out.RTCSessionDescription({ type: d.type, sdp: write(d.d) }) : null; }

/** Does things one after the other, in the order that they were asked for. */
function chain(s, op) {
  const { promise, resolve, reject } = Promise.withResolvers();
  const done = (f) => (v) => {
    if (s.closed) return;
    f(v);
    s.chain.shift();
    if (s.chain.length) s.chain[0]();
    else if (s.later) { s.later = false; updateNeeds(s); }
  };
  s.chain.push(() => { let p; try { p = Promise.resolve(op()); } catch (e) { p = Promise.reject(e); } p.then(done(resolve), done(reject)); });
  if (s.chain.length === 1) s.chain[0]();
  return promise;
}
function checkState(s, type, remote) {
  const now = s.signalingState, me = remote ? 'remote' : 'local', you = remote ? 'local' : 'remote';
  const ok = type === 'rollback' ? now === `have-${me}-offer` || now === `have-${you}-offer` : type === 'offer' ? now === 'stable' || now === `have-${me}-offer` : now === `have-${you}-offer` || now === `have-${me}-pranswer`;
  if (!ok) throw error('InvalidStateError', `Failed to execute 'set${remote ? 'Remote' : 'Local'}Description' on 'RTCPeerConnection': Failed to set ${me} ${type} sdp: Called in wrong state: ${now}`);
}

// ---- what is still to be agreed on ---------------------------------------

function needsWork(s) {
  if (s.restart && waysOf(s).some((w) => s.restart.get(w) === w.ufrag)) return true;
  const d = s.currentLocal, l = d ? means(d.d) : [], r = s.currentRemote ? means(s.currentRemote.d) : [];
  if (s.wantsChannels && !l.some((m) => m.kind === 'application' && !m.rejected)) return true;
  for (const t of s.transceivers) {
    if (t.stopping && !t.stopped) return true;
    if (t.stopped) { if (t.mid !== null && l.some((m, i) => m.mid === t.mid && !m.rejected && !r[i]?.rejected)) return true; continue; }
    const i = l.findIndex((m) => m.mid === t.mid);
    if (t.mid === null || i < 0) return true;
    const m = l[i];
    if (sends(t.direction)) {
      const ids = m.streams.map((x) => x[0]).filter((x) => x !== '-');
      if (!m.streams.length || ids.length !== t.sender.streams.length || ids.some((x) => !t.sender.streams.includes(x))) return true;
    }
    if (d.type === 'offer') { if (m.dir !== t.direction && turned(r[i]?.dir ?? 'inactive') !== t.direction) return true; }
    else if (m.dir !== both(t.direction, turned(r[i]?.dir ?? 'sendrecv'))) return true;
  }
  return false;
}
function updateNeeds(s) {
  if (s.closed) return;
  if (s.chain.length) { s.later = true; return; }
  task(() => {
    if (s.closed) return;
    if (s.chain.length) { s.later = true; return; }
    if (s.signalingState !== 'stable') return;
    if (!needsWork(s)) { s.needs = false; return; }
    if (s.needs) return;
    s.needs = true;
    N.fire(s.o, 'negotiationneeded');
  });
}

// ---- offers and answers --------------------------------------------------

/** The codecs that a transceiver may use, as the page wants them. */
function codecsFor(t) {
  const table = tableOf(t.kind).filter((c) => !c.seen || t.direction !== 'sendonly');
  if (!t.wants.length) return table;
  const l = [], again = t.wants.some((k) => k === 'RTX');
  for (const k of t.wants) for (const c of table) if (c.key === k) { l.push(c); const x = again && table.find((o) => o.of === c); if (x) l.push(x); }
  return l;
}
/** Numbers for formats that agree with those that were used before. */
function numbers(s, kind, l) {
  const known = s.pts.get(kind) ?? new Map(), used = new Set([...s.pts.values()].flatMap((m) => [...m.values()]));
  return l.map((c) => {
    let pt = known.get(c.key);
    if (pt === undefined) {
      pt = c.pt;
      if (used.has(pt)) for (const [a, b] of [[96, 127], [35, 63]]) { for (pt = a; pt <= b && (used.has(pt) || tableOf(kind).some((x) => x.pt === pt)); pt++); if (pt <= b) break; }
      used.add(pt);
      if (!s.pts.has(kind)) s.pts.set(kind, known);
      known.set(c.key, pt);
    }
    return { ...c, pt };
  });
}
function codecLines(kind, l) {
  const out = [];
  for (const c of l) {
    out.push(`a=rtpmap:${c.pt} ${c.name}/${c.clock}${c.channels > 1 ? `/${c.channels}` : ''}`);
    if (kind === 'video' && c.name !== 'rtx') out.push(`a=rtcp-fb:${c.pt} goog-remb`, `a=rtcp-fb:${c.pt} ccm fir`, `a=rtcp-fb:${c.pt} nack`, `a=rtcp-fb:${c.pt} nack pli`);
    if (c.name === 'rtx') out.push(`a=fmtp:${c.pt} apt=${l.find((o) => o.key === c.of.key).pt}`);
    else if (c.fmtp) out.push(`a=fmtp:${c.pt} ${c.fmtp}`);
  }
  return out;
}
const credentials = (w) => w.fresh ? w.next ??= newCredentials() : [w.ufrag, w.password];
const newCredentials = () => [uuid().slice(0, 4), uuid().replace(/-/g, '').slice(0, 24)];
function printOf(s) { s.certificate ??= out.RTCCertificate.of(s.config.certificates[0] ?? certificate(2592e6)); return `a=fingerprint:sha-256 ${s.certificate.print.toUpperCase()}`; }
const rejected = (kind, mid, formats = ['0']) => ({ kind, port: 0, proto: kind === 'application' ? 'UDP/DTLS/SCTP' : 'UDP/TLS/RTP/SAVPF', formats, lines: ['c=IN IP4 0.0.0.0', ...(mid === null ? [] : [`a=mid:${mid}`]), 'a=inactive'] });
/** The lines that all sections with a transport have. */
const wayLines = (s, w, setup, mid) => { const [u, p] = credentials(w); return [`a=ice-ufrag:${u}`, `a=ice-pwd:${p}`, 'a=ice-options:trickle', printOf(s), `a=setup:${setup}`, `a=mid:${mid}`]; };
const dataSection = (s, w, setup, mid, proto = 'UDP/DTLS/SCTP') => ({ kind: 'application', port: 9, proto, formats: ['webrtc-datachannel'], lines: ['c=IN IP4 0.0.0.0', ...wayLines(s, w, setup, mid), 'a=sctp-port:5000', 'a=max-message-size:262144'] });
/** A section for a transceiver. */
function mediaSection(s, t, { way, setup, mid, dir, codecs, exts, rids }) {
  const { sender } = t, lines = ['c=IN IP4 0.0.0.0', 'a=rtcp:9 IN IP4 0.0.0.0', ...wayLines(s, way, setup, mid)];
  for (const x of exts) lines.push(`a=extmap:${x.id}${x.dir && x.dir !== 'sendrecv' ? `/${x.dir}` : ''} ${x.uri}`);
  lines.push(`a=${dir}`);
  if (sends(dir)) for (const m of sender.streams.length ? sender.streams : ['-']) lines.push(`a=msid:${m} ${sender.label}`);
  lines.push('a=rtcp-mux', 'a=rtcp-rsize', ...codecLines(t.kind, codecs));
  if (sends(dir)) {
    if (rids.length > 1 || rids[0] && !sender.encodings[0].plain) { for (const r of rids) lines.push(`a=rid:${r} send`); lines.push(`a=simulcast:send ${rids.join(';')}`); }
    else {
      const e = sender.encodings[0], again = t.kind === 'video' && codecs.some((c) => c.name === 'rtx');
      if (again) lines.push(`a=ssrc-group:FID ${e.ssrc} ${e.again}`);
      for (const n of again ? [e.ssrc, e.again] : [e.ssrc]) lines.push(`a=ssrc:${n} cname:${s.cname}`, `a=ssrc:${n} msid:${sender.streams[0] ?? '-'} ${sender.label}`);
    }
  }
  return { kind: t.kind, port: 9, proto: 'UDP/TLS/RTP/SAVPF', formats: codecs.map((c) => c.pt), lines };
}
const extensionsFor = (s, t) => t.extensions.filter((x) => x.direction !== 'stopped').map((x) => { let id = s.exts.get(x.uri); if (id === undefined) { id = x.id; while ([...s.exts.values()].includes(id)) id++; s.exts.set(x.uri, id); } return { id, uri: x.uri, dir: x.direction }; });
const head = (s, mids, body) => ['v=0', `o=- ${s.session} ${++s.version} IN IP4 127.0.0.1`, 's=-', 't=0 0', ...(mids.length ? [`a=group:BUNDLE ${mids.join(' ')}`] : []), 'a=extmap-allow-mixed', 'a=msid-semantic: WMS', ...body];
const freshMid = (s, taken) => { let m; do m = `${s.mids++}`; while (taken.has(m)); taken.add(m); return m; };
/** The transport for a section of an offer: the one that it has, or that of
 * its bundle, or a new one. */
function wayFor(s, mid) {
  const l = s.lines.find((x) => x.mid === mid);
  if (l?.way && !l.off) return l.way;
  if (s.group) return s.group;
  s.spare ??= new Map();
  if (!s.spare.has(mid)) s.spare.set(mid, s.config.bundlePolicy === 'max-bundle' && s.spare.size ? [...s.spare.values()][0] : newWay(s));
  return s.spare.get(mid);
}
function makeOffer(s, restart) {
  const media = [], plan = [], mids = [], taken = new Set(s.lines.map((l) => l.mid)), free = s.transceivers.filter((t) => t.mid === null && !t.stopping), put = (t, mid) => {
    const way = wayFor(s, mid), codecs = numbers(s, t.kind, codecsFor(t));
    media.push(mediaSection(s, t, { way, setup: 'actpass', mid, dir: t.direction, codecs, exts: extensionsFor(s, t), rids: t.sender.encodings.map((e) => e.p.rid).filter((r) => r !== undefined) }));
    plan.push([mid, t]); mids.push(mid);
  };
  for (const w of waysOf(s)) w.fresh = !!w.gathered && (restart || s.restart?.get(w) === w.ufrag);
  const data = (mid) => { media.push(dataSection(s, wayFor(s, mid), 'actpass', mid)); plan.push([mid, null]); mids.push(mid); };
  let hasData = false;
  for (const l of s.lines) {
    if (l.kind === 'application' && !l.off) { hasData = true; data(l.mid); continue; }
    const t = l.t;
    if (t && !t.stopping && !t.stopped) { put(t, l.mid); continue; }
    // A place that nobody uses any more serves another one.
    if (l.off || t?.stopped) {
      const i = free.findIndex(() => true);
      if (i >= 0) { put(free.splice(i, 1)[0], freshMid(s, taken)); continue; }
    }
    media.push(rejected(l.kind, l.mid)); plan.push([l.mid, t]);
  }
  if (s.config.alwaysNegotiateDataChannels && !hasData) { hasData = true; data(freshMid(s, taken)); }
  for (const t of free) put(t, freshMid(s, taken));
  if (s.wantsChannels && !hasData) data(freshMid(s, taken));
  return { sdp: write({ head: head(s, mids, []), media }), plan };
}
function makeAnswer(s) {
  const o = s.pendingRemote ?? s.currentRemote, l = means(o.d), group = groupOf(o.d), media = [], mids = [];
  l.forEach((m, i) => {
    const line = s.lines[i], t = line.t, formats = o.d.media[i].formats, setup = line.way?.client === null || !line.way ? m.setup === 'active' ? 'passive' : 'active' : line.way.client ? 'active' : 'passive';
    const no = () => media.push({ ...rejected(m.kind, m.mid, formats), proto: o.d.media[i].proto });
    if (m.rejected || line.off) return no();
    line.way.fresh = !!line.way.gathered && !!line.way.far && m.ufrag !== line.way.far[0];
    if (m.kind === 'application') media.push(dataSection(s, line.way, setup, m.mid, o.d.media[i].proto));
    else {
      const codecs = answerCodecs(t, m);
      if (t.stopping || !codecs.some(isMedia)) return no();
      const exts = m.extensions.map((x) => ({ x, own: t.extensions.find((e) => e.uri === x.uri) })).filter(({ own }) => own && own.direction !== 'stopped').map(({ x, own }) => ({ id: x.id, uri: x.uri, dir: both(own.direction, turned(x.dir)) }));
      const rids = m.simulcast && /recv/.test(m.simulcast) ? t.sender.encodings.map((e) => e.p.rid).filter((r) => r !== undefined) : [];
      media.push(mediaSection(s, t, { way: line.way, setup, mid: m.mid, dir: both(t.direction, turned(m.dir)), codecs, exts, rids }));
    }
    // Sections of peers that know no names for them have none either.
    if (m.mid === null) { const k = media.at(-1); k.lines = k.lines.filter((x) => !x.startsWith('a=mid:')); } else if (group?.includes(m.mid)) mids.push(m.mid);
  });
  return { sdp: write({ head: head(s, mids, []), media }) };
}
/** The codecs of an offer that a transceiver takes, in the order of the offer
 * unless the page wants another. */
function answerCodecs(t, m) {
  const own = codecsFor(t), l = [];
  for (const c of m.codecs) { const x = own.find((o) => o.key === c.key); if (x && !l.some((o) => o.pt === c.pt)) l.push({ ...x, pt: c.pt, fmtp: x.fmtp, of: x.of }); }
  if (t.wants.length) l.sort((a, b) => own.findIndex((o) => o.key === a.key) - own.findIndex((o) => o.key === b.key));
  return l.filter((c) => c.name !== 'rtx' || l.some((o) => o.key === c.of.key));
}

// ---- descriptions --------------------------------------------------------

/** Turns down what cannot be used at all. */
function checkRemote(s, d, type) {
  const bad = (text) => { throw error('InvalidAccessError', `Failed to execute 'setRemoteDescription' on 'RTCPeerConnection': Failed to set remote ${type} sdp: ${text}`); };
  const l = means(d);
  const group = groupOf(d);
  for (const m of l) {
    if (m.rejected || group?.includes(m.mid) && group[0] !== m.mid && m.ufrag === undefined) continue;
    if (m.ufrag !== undefined && !/^[a-z0-9+/]{4,256}$/i.test(m.ufrag) || m.password !== undefined && !/^[a-z0-9+/]{22,256}$/i.test(m.password)) bad('Invalid ICE parameters: ICE ufrag or pwd contains invalid characters or has an invalid length.');
    for (const c of m.codecs) if (c.pt >= 64 && c.pt <= 95) bad(`The payload type ${c.pt} is not allowed.`);
    for (const x of m.extensions) { const own = s.transceivers.find((t) => t.mid === m.mid)?.used?.extensions.find((y) => y.id === x.id && y.uri !== x.uri); if (own) bad(`RTP extension ID reassignment from ${own.uri} to ${x.uri} with ID ${x.id}.`); }
    if (m.ufrag === undefined || m.password === undefined) bad('Called with SDP without ice-ufrag and ice-pwd.');
    if (!m.prints.length) bad('Called with SDP without DTLS fingerprint.');
    if (type !== 'offer' && m.setup === 'actpass') bad('Answerer must use either active or passive value for setup attribute.');
    if ((m.kind === 'audio' || m.kind === 'video') && !m.mux) bad('RTCP-MUX is not enabled when it is required.');
  }
  const mids = l.map((m) => m.mid).filter((m) => m !== null);
  if (new Set(mids).size !== mids.length) bad('Duplicate a=mid value.');
  const last = s.lines;
  if (type === 'offer' ? l.length < last.length && s.currentRemote : l.length !== last.length) bad("The order of m-lines in subsequent offer doesn't match order from previous offer/answer.");
  if (type !== 'offer') l.forEach((m, i) => {
    const o = (s.pendingLocal ?? s.currentLocal).d, dir = meaning(o, o.media[i]).dir;
    if (!m.rejected && (m.kind === 'audio' || m.kind === 'video') && (sends(m.dir) && !hears(dir) || hears(m.dir) && !sends(dir))) bad('Incompatible send direction.');
    if (m.kind !== last[i].kind || m.mid !== null && m.mid !== last[i].mid) bad("The order of m-lines in answer doesn't match order in offer. Rejecting answer."); });
  else last.forEach((x, i) => { if (!x.off && l[i].kind !== x.kind) bad("The order of m-lines in subsequent offer doesn't match order from previous offer/answer."); });
}
/** Keeps how things are, for the case that an offer is taken back. */
function save(s) {
  s.saved = { ways: waysOf(s).map((w) => [w, w.ufrag, w.password]), lines: s.lines.map((l) => ({ ...l })), sctp: s.sctp, group: s.group, list: new Set(s.transceivers), channels: s.wantsChannels, ts: s.transceivers.map((t) => ({ t, mid: t.mid, stopped: t.stopped, current: t.currentDirection, fired: t.fired, streams: [...t.receiver.streams], receives: t.receives, encodings: t.sender.encodings.map((e) => ({ ...e, p: { ...e.p } })), sent: t.sent })) };
}
async function apply(s, type, sdp, remote) {
  if (type === 'rollback') {
    await later(s);
    return rollback(s);
  }
  const d = parse(sdp);
  if (remote) checkRemote(s, d, type);
  else {
    const l = means(d);
    if (type === 'offer' ? l.length < s.lines.length : l.length !== s.lines.length) throw error('InvalidModificationError', `Failed to execute 'setLocalDescription' on 'RTCPeerConnection': Failed to set local ${type} sdp: The order of m-lines doesn't match.`);
    const last = type === 'offer' ? s.offered : s.answered;
    // Those that were made before something changed are of no use any more.
    if (!last) throw error('InvalidModificationError', `Failed to execute 'setLocalDescription' on 'RTCPeerConnection': Failed to set local ${type} sdp: The SDP does not match the previously generated SDP for this type`);
    // What scripts change in between is taken, unless it changes who does what.
    const o = means(parse(last.sdp));
    if (o.length !== l.length || l.some((m, i) => m.kind !== o[i].kind || m.dir !== o[i].dir || m.mid !== o[i].mid || m.rejected !== o[i].rejected || !m.rejected && m.ufrag !== o[i].ufrag)) throw error('InvalidModificationError', `Failed to execute 'setLocalDescription' on 'RTCPeerConnection': Failed to set local ${type} sdp: The SDP does not match the previously generated SDP for this type`);
    for (const m of l) if (!m.rejected && (m.ufrag === undefined || m.password === undefined)) throw error('InvalidAccessError', `Failed to execute 'setLocalDescription' on 'RTCPeerConnection': Failed to set local ${type} sdp: Called with SDP without ice-ufrag and ice-pwd.`);
  }
  await later(s);
  const events = [], tracks = [], before = s.signalingState;
  if (type === 'offer') { if (!s.saved) save(s); }
  if (remote) applyRemote(s, type, d, events, tracks); else applyLocal(s, type, d, events, tracks);
  const it = { type, d };
  if (type === 'offer') { if (remote) s.pendingRemote = it; else s.pendingLocal = it; s.signalingState = remote ? 'have-remote-offer' : 'have-local-offer'; }
  else if (type === 'pranswer') { if (remote) s.pendingRemote = it; else s.pendingLocal = it; s.signalingState = remote ? 'have-remote-pranswer' : 'have-local-pranswer'; }
  else {
    if (remote) { s.currentRemote = it; s.currentLocal = s.pendingLocal; } else { s.currentLocal = it; s.currentRemote = s.pendingRemote; }
    s.pendingLocal = s.pendingRemote = s.saved = null;
    s.offered = s.answered = null;
    s.signalingState = 'stable';
    s.spare = null;
    settle(s);
    if (s.restart && !waysOf(s).some((w) => s.restart.get(w) === w.ufrag)) s.restart = null;
  }
  for (const t of s.transceivers) t.sender.asked = null;
  if (type !== 'offer') connect(s);
  const begin = [];
  if (!remote) for (const [i, m] of means(d).entries()) {
    const { way, off, mid } = s.lines[i];
    s.lines[i].shown = true;
    if (!way || off || m.rejected || way.mid !== mid) continue;
    if (way.ufrag !== m.ufrag) { [way.ufrag, way.password, way.next] = [m.ufrag, m.password, null]; }
    // What is known already is said again.
    if (way.lines?.of === m.ufrag) { const k = d.media[i]; for (const c of way.lines) addLine(k, c); if (way.gather === 'complete') k.found.push('a=end-of-candidates'); it.o = undefined; }
    begin.push([way, m]);
  }
  finish(s, before, events, tracks);
  if (!waysOf(s).length) updateGathering(s);
  // Those who wait for the description hear of it first.
  task(() => { if (s.closed) return; for (const [w, m] of begin) gather(s, w, m.ufrag, m.password); updateGathering(s); });
  updateStates(s);
}
function finish(s, before, events, tracks) {
  if (type(s) === 'stable') { s.needs = false; updateNeeds(s); }
  if (before !== s.signalingState) N.fire(s.o, 'signalingstatechange');
  for (const f of events) f();
  for (const t of tracks) {
    if (s.closed) return;
    fire(s.o, 'RTCTrackEvent', 'track', { track: t.receiver.track, receiver: t.receiver.o, streams: t.receiver.streams, transceiver: t.o });
    for (const m of t.receiver.streams) if (!s.shownStreams?.has(m)) { (s.shownStreams ??= new WeakMap()).set(m, true); const e = new Event('addstream'); Object.defineProperty(e, 'stream', { value: m, enumerable: true }); N.fire(s.o, e); }
  }
}
const type = (s) => s.signalingState;
/** Everybody has agreed. */
function settle(s) {
  const r = means(s.currentRemote.d), l = means(s.currentLocal.d);
  s.lines.forEach((x, i) => {
    x.off = l[i].rejected || r[i].rejected;
    const t = x.t;
    // One that the other side did not want can be offered again.
    if (x.off && t && !t.stopped) { if (s.currentLocal.type === 'offer' && l[i].rejected) stopped(t); else { t.currentDirection = 'inactive'; stopSending(t.sender); } }
    const e = t?.sender.encodings, m = r[i];
    if (t && !x.off && (e.length > 1 || e[0].p.rid !== undefined)) {
      const own = m.simulcast && /recv ([^ ]+)/.exec(m.simulcast)?.[1].split(';').map((r) => r.split(',')[0]);
      // Without an answer to it, only the first is left.
      let now = own ? e.filter((x) => own.some((r) => r.replace(/^~/, '') === x.p.rid)) : [e[0]];
      if (!now.length) now = [e[0]];
      if (own) { for (const x of now) if (s.currentLocal.type === 'offer' && own.includes(`~${x.p.rid}`)) x.p.active = false; } else now[0].plain = true;
      t.sender.encodings = now;
      for (const x of e) if (!now.includes(x)) act(s, null, 'unsend', x.ssrc);
    }
    if (t) t.settled = true;
    if (t?.stopped) x.off = true;
  });
  for (const t of s.transceivers) if (t.stopped) { t.mid = null; t.line = null; }
  s.transceivers = s.transceivers.filter((t) => !t.stopped);
  if (s.sctp && s.lines.every((x) => x.kind !== 'application' || x.off)) { s.sctp = null; }
}
function stopped(t) {
  t.stopped = t.stopping = true; t.currentDirection = 'stopped';
  stopSending(t.sender, true);
  task(() => { if (t.stopped) endReceiver(t.receiver); });
}
function endReceiver(r) { if (r.track.readyState === 'live') endTrack(r.track, true); }

/** Has sections use the transport of the first of their bundle. */
function bundle(s, group) {
  if (!group?.length) return;
  const l = s.lines.filter((x) => group.includes(x.mid) && x.way), first = s.group ?? l.find((x) => x.mid === group[0])?.way ?? l[0]?.way;
  if (!first) return;
  s.group = first;
  const old = new Set(l.map((x) => x.way));
  for (const x of l) x.way = first;
  for (const w of old) if (w !== first && !s.lines.some((x) => x.way === w)) { act(s, w, 'stop'); w.apart = true; task(() => { if (w.over) return; w.over = true; N.fire(w.iceO, 'statechange'); N.fire(w.dtlsO, 'statechange'); }); }
  if (s.sctp && l.some((x) => x.kind === 'application')) s.sctp.way = first;
}
const mostOf = (m) => m.most === undefined ? 65536 : Number(m.most);
function useChannels(s, way, m) {
  if (!s.sctp) { s.sctp = { s, way, state: 'connecting', maxMessageSize: 65536, maxChannels: null }; s.sctp.o = out.RTCSctpTransport(s.sctp); }
  s.sctp.way = way;
  if (m) { const n = mostOf(m); s.sctp.maxMessageSize = n === 0 ? 262144 : Math.min(n, 262144); s.sctp.port = m.port; if (s.signalingState === 'have-remote-offer' || !s.currentRemote) s.sctp.maxMessageSize = Math.min(s.sctp.maxMessageSize, 262144); }
}
function applyLocal(s, kind, d, events) {
  const l = means(d);
  l.forEach((m, i) => {
    let x = s.lines[i];
    if (kind === 'offer') {
      const [mid, t] = s.offered.plan[i] ?? [m.mid, null];
      if (!x || x.mid !== mid) { x = s.lines[i] = { mid, kind: m.kind, t, way: null, off: false }; if (t) { t.mid = mid; t.line = x; } }
      if (m.rejected) return;
      if (x.off) { x.off = false; x.way = null; }
      if (!x.way) { x.way = wayFor(s, mid); x.way.mid ??= mid; if (x.way.role === null) x.way.role = 'controlling'; }
      if (m.kind === 'application') useChannels(s, x.way, null);
    } else if (x.t && !m.rejected) direct(s, x.t, m.dir, events, []);
  });
  if (kind === 'answer') bundle(s, groupOf(d));
}
/** What a transceiver does from now on. */
function direct(s, t, dir, events) {
  t.currentDirection = dir;
  if (sends(dir)) t.sent = true;
}
function applyRemote(s, kind, d, events, tracks) {
  const l = means(d), group = groupOf(d);
  l.forEach((m, i) => {
    let x = s.lines[i];
    if (kind === 'offer') {
      if (!x || x.off && !m.rejected) x = s.lines[i] = { mid: m.mid, kind: m.kind, t: null, way: null, off: false };
      if (m.mid === null) x.mid = m.mid = `${i}`;
      x.mid = m.mid;
      if (m.rejected) { x.gone = true; } else {
        // All of a bundle begin with the transport of its first.
        const first = group?.includes(m.mid) ? s.lines.find((o) => o !== x && o.way && !o.off && group.includes(o.mid))?.way : null;
        if (!x.way) { x.way = (group?.includes(m.mid) ? s.group : null) ?? first ?? newWay(s); x.way.mid ??= m.mid; if (x.way.role === null) x.way.role = m.lite ? 'controlling' : 'controlled'; }
      }
      if (m.kind === 'application') { if (!m.rejected) useChannels(s, x.way, m); return; }
      if (m.kind !== 'audio' && m.kind !== 'video') { x.off = true; return; }
    } else if (m.kind === 'application') { if (!m.rejected && s.sctp) useChannels(s, x.way, m); return; }
    let t = x.t;
    const dir = turned(m.dir);
    if (kind === 'offer' && !t) {
      if (sends(dir) && !m.rejected) t = s.transceivers.find((o) => o.added && o.mid === null && !o.stopping && o.kind === m.kind);
      if (!t) { t = newTransceiver(s, m.kind, null, { direction: 'recvonly', id: m.streams[0]?.[1] }); t.byRemote = true; }
      x.t = t; t.mid = m.mid; t.line = x;
    }
    if (!t) return;
    if (m.rejected) { if (kind === 'offer' && !t.stopped) stopped(t); }
    const pts = s.pts.get(m.kind) ?? new Map();
    s.pts.set(m.kind, pts);
    if (kind === 'offer') { for (const c of m.codecs) if (!c.key.startsWith('RTX:') || c.of) pts.set(c.key, c.pt); for (const e of m.extensions) s.exts.set(e.uri, e.id); }
    if (kind === 'offer' && m.kind === 'video' && m.simulcast && /recv/.test(m.simulcast) && t.sender.encodings.length === 1 && !t.settled) {
      const rids = [...new Set(/recv ([^ ]+)/.exec(m.simulcast)[1].split(';').map((r) => r.split(',')[0].replace(/^~/, '')))];
      t.sender.encodings = rids.map((rid, i) => newEncoding({ active: true, rid, scaleResolutionDownBy: 2 ** (rids.length - 1 - i) }));
      for (const e of t.sender.encodings) s.senders.set(e.ssrc, t.sender);
    }
    if (kind !== 'offer') {
      direct(s, t, m.rejected ? 'inactive' : dir, events);
    }
    const receives = hears(dir) && !m.rejected;
    const more = associate(s, t, receives ? m.streams.map((x) => x[0]).filter((x) => x !== '-') : [], events);
    if (receives && (!t.fired || more)) { tracks.push(t); t.fired = true; }
    if (!receives) { if (t.fired || t.receives) events.push(() => muteTrack(t.receiver.track, true)); t.fired = false; }
    t.receives = receives;
  });
  if (kind !== 'offer') bundle(s, group);
}
/** Puts a remote track into the streams that the other side says. */
function associate(s, t, ids, events) {
  const r = t.receiver, now = ids.map((id) => { let m = s.streams.get(id); if (!m) s.streams.set(id, m = newMediaStream(id)); return m; });
  const more = now.some((m) => !r.streams.includes(m));
  setStreams(t, now, events);
  return more;
}
function setStreams(t, now, events) {
  const r = t.receiver, was = r.streams;
  r.streams = now;
  for (const m of was) if (!now.includes(m)) events.push(() => { if (dropTrack(m, r.track)) N.fire(m, new global.MediaStreamTrackEvent('removetrack', { track: r.track })); });
  for (const m of now) if (!was.includes(m)) { events.push(() => { if (putTrack(m, r.track)) N.fire(m, new global.MediaStreamTrackEvent('addtrack', { track: r.track })); }); }
}
function rollback(s) {
  const o = s.saved, before = s.signalingState, events = [], tracks = [];
  s.pendingLocal = s.pendingRemote = s.saved = null;
  s.signalingState = 'stable';
  if (o) {
    for (const [w, ufrag, password] of o.ways) if (w.ufrag !== ufrag) { [w.ufrag, w.password] = [ufrag, password]; if (w.gathered && w.gathered !== ufrag) { w.gathered = ufrag; act(s, w, 'gather', ufrag, password, s.config.iceTransportPolicy === 'relay', consent.camera !== 'granted' && consent.microphone !== 'granted', flatServers(s)); } }
    const kept = new Set(o.lines.map((l) => l.way));
    for (const l of s.lines) if (l.way && !kept.has(l.way) && !s.spare?.size) { act(s, l.way, 'stop'); l.way.over = true; }
    s.lines = o.lines; s.group = o.group;
    if (s.sctp !== o.sctp) s.sctp = o.sctp;
    for (const t of [...s.transceivers]) {
      const v = o.ts.find((x) => x.t === t);
      if (v) {
        [t.mid, t.currentDirection, t.sent, t.stopped, t.stopping] = [v.mid, v.current, v.sent, v.stopped, v.stopped || t.stopping && !t.stopped];
        t.line = s.lines.find((l) => l.mid === v.mid && v.mid !== null) ?? null;
        if (v.encodings.length !== t.sender.encodings.length) t.sender.encodings = v.encodings;
        if (t.receives && !v.receives) events.push(() => muteTrack(t.receiver.track, true));
        [t.receives] = [v.receives];
        const again = v.streams.some((m) => !t.receiver.streams.includes(m));
        setStreams(t, v.streams, events);
        if (v.fired && (!t.fired || again)) tracks.push(t);
        t.fired = v.fired;
      } else {
        t.mid = null; t.line = null; t.receives = false; t.fired = false;
        setStreams(t, [], events);
        if (t.sender.encodings.length > 1 || t.sender.encodings[0].p.rid !== undefined) { t.sender.encodings = [newEncoding({ active: true, scaleResolutionDownBy: 1 })]; s.senders.set(t.sender.encodings[0].ssrc, t.sender); }
        if (t.byRemote && !t.added) { s.transceivers.splice(s.transceivers.indexOf(t), 1); stopped(t); } else t.byRemote = false;
      }
    }
    s.spare = null;
  }
  finish(s, before, events, tracks);
  updateGathering(s);
  updateStates(s);
}

async function addCandidate(s, d) {
  const it = s.pendingRemote ?? s.currentRemote;
  if (!it) throw error('InvalidStateError', "Failed to execute 'addIceCandidate' on 'RTCPeerConnection': The remote description was null");
  await undefined;
  const bad = () => error('OperationError', "Failed to execute 'addIceCandidate' on 'RTCPeerConnection': Error processing ICE candidate");
  const l = means(it.d), i = d.sdpMid !== null ? l.findIndex((m) => m.mid === d.sdpMid) : d.sdpMLineIndex !== null ? d.sdpMLineIndex : -1;
  const over = d.candidate === '';
  if ((d.sdpMid !== null || d.sdpMLineIndex !== null) && (i < 0 || i >= l.length)) throw bad();
  if (d.usernameFragment !== null && !l.some((m, k) => (i < 0 || k === i) && m.ufrag === d.usernameFragment)) throw bad();
  const c = candidate({ ...d, candidate: d.candidate.replace(/^a=/, '') });
  if (!over && c.foundation === null) throw bad();
  await later(s);
  for (let k = i < 0 ? 0 : i; k < (i < 0 ? l.length : i + 1); k++) {
    const { way, off } = s.lines[k] ?? {}, m = it.d.media[k];
    const line = over ? 'a=end-of-candidates' : `a=${d.candidate.replace(/^a=/, '')}`;
    (m.found ??= []).push(line);
    if (!way || off) continue;
    if (over) { way.ended = true; if (way.far) act(s, way, 'over'); else way.waits.push(null); continue; }
    const o = out.RTCIceCandidate({ ...c, usernameFragment: d.usernameFragment ?? l[k].ufrag });
    if (way.mid !== s.lines[k].mid) continue;
    way.remotes.push(o);
    if (way.far) act(s, way, 'candidate', d.candidate.replace(/^a=/, '')); else way.waits.push(d.candidate.replace(/^a=/, ''));
  }
  it.o = undefined;
}

// ---- what goes over the transports ---------------------------------------

/** Tells the transports what was agreed on. */
function connect(s) {
  const local = s.pendingLocal && s.signalingState !== 'stable' ? s.pendingLocal : s.currentLocal, remote = s.pendingRemote && s.signalingState !== 'stable' ? s.pendingRemote : s.currentRemote;
  if (!local || !remote) return;
  const l = means(local.d), r = means(remote.d), answer = local.type === 'offer' ? r : l, byWay = new Map();
  s.lines.forEach((x, i) => {
    const w = x.way;
    if (!w || x.off || l[i].rejected || r[i].rejected) return;
    if (!byWay.has(w)) byWay.set(w, []);
    byWay.get(w).push(i);
    const m = r[i];
    if (w.mid !== x.mid && byWay.get(w).length > 1) return;
    act(s, w, 'role', w.role === 'controlling');
    if (w.far?.[0] !== m.ufrag || w.far[1] !== m.password) {
      if (w.far) w.remotes = [];
      w.far = [m.ufrag, m.password];
      act(s, w, 'remote', m.ufrag, m.password, m.lite);
      w.heardOf = new Set();

      for (const c of w.waits) act(s, w, c === null ? 'over' : 'candidate', c ?? '');
      w.waits = [];
    }
    for (const c of m.candidates) if (!w.heardOf.has(c)) {
      w.heardOf.add(c);
      act(s, w, 'candidate', `candidate:${c}`);
      w.remotes.push(out.RTCIceCandidate(candidate({ candidate: `candidate:${c}`, sdpMid: x.mid, sdpMLineIndex: i, usernameFragment: m.ufrag })));
    }
    const prints = m.prints.flat().join(' ');
    if (!w.began || w.prints !== prints) {
      w.began = true; w.prints = prints;
      const active = answer[i].setup === 'active', client = (local.type === 'offer') !== active;
      w.client = client;
      act(s, w, 'dtls', client, s.certificate.bytes, s.certificate.key, m.prints.flat());
    }
    w.used = true;
  });
  for (const [w, list] of byWay) {
    let ears = false;
    for (const i of list) {
      const { t, kind } = s.lines[i], a = l[i], b = r[i];
      if (kind === 'application') {
        for (const c of s.fresh) numberChannel(s, c);
        if (!s.sctp.began) { s.sctp.began = true; act(s, w, 'sctp', a.port, b.port, b.most === undefined ? 65536 : Number(b.most)); }
        continue;
      }
      if (!t) continue;
      const id = (uri) => b.extensions.find((x) => x.uri === uri && a.extensions.some((y) => y.uri === uri))?.id ?? 0;
      t.used = { codecs: b.codecs.filter((c) => a.codecs.some((o) => o.key === c.key)), hears: a.codecs.filter((c) => b.codecs.some((o) => o.key === c.key)), extensions: b.extensions.filter((x) => a.extensions.some((y) => y.uri === x.uri)), bits: b.bits, cname: b.cname };
      t.way = w;
      for (const e of t.sender.encodings) if (e.p.codec && !t.used.codecs.some((c) => sameCodec(t.kind, c, e.p.codec))) delete e.p.codec;
      if (sends(t.currentDirection)) startSending(t, id); else stopSending(t.sender);
      if (hears(t.currentDirection) && b.rids.length === 0 || hears(t.currentDirection) && b.ssrcs.length) {
        const nack = t.kind === 'video';
        act(s, w, 'ear', t.receiver.ear, t.mid ?? '', id(MID), id(LEVEL), nack);
        for (const c of t.used.hears) {
          const n = c.name.toUpperCase();
          if (n === 'RTX') { if (c.of) act(s, w, 'kind', c.pt, 'RTX', c.clock, 0, c.of.pt); } else act(s, w, 'kind', c.pt, n, c.clock, c.channels || 1);
        }
        const pairs = b.groups.filter((g) => g[0] === 'FID').map((g) => [Number(g[1]), Number(g[2])]);
        for (const n of b.ssrcs) { const p = pairs.find((x) => x[1] === n); act(s, w, 'source', n, p ? p[0] : null); }
        ears = true;
      }
      if (hears(t.currentDirection)) beginReceiver(t.receiver);
    }
    if (ears || w.heard) act(s, w, 'listen');
    w.heard = ears;
  }
}
const known = (n) => ['VP8', 'H264', 'AV1', 'OPUS', 'PCMU', 'PCMA'].includes(n.toUpperCase());
/** The codec that is used for sending. */
function codecOf(sender, e) {
  const l = sender.t.used?.codecs.filter((c) => isMedia(c) && known(c.name)) ?? [];
  const w = e?.p.codec;
  return (w && l.find((c) => `${sender.t.kind}/${c.name}`.toLowerCase() === w.mimeType.toLowerCase() && (w.sdpFmtpLine === undefined || keyOf({ ...c, fmtp: w.sdpFmtpLine }) === c.key))) ?? l[0];
}
function startSending(t, id) {
  const { sender, s } = t, w = t.way;
  if (id) sender.ids = [id(MID), id(LEVEL), id(RID)];
  sender.sending = true;
  for (const e of sender.encodings) {
    const c = codecOf(sender, e);
    if (!c) return;
    const again = t.used.codecs.find((x) => /^rtx$/i.test(x.name) && x.of?.pt === c.pt), [mid, level, rid] = sender.ids;
    e.way = w; e.codec = c;
    if (e.p.scalabilityMode !== undefined && e.p.scalabilityMode !== `L1T${layersOf(c, e.p.scalabilityMode)}`) e.p.scalabilityMode = 'L1T1';
    act(s, w, 'send', e.ssrc, c.pt, c.name.toUpperCase(), c.clock, again ? e.again : null, again ? again.pt : null, s.cname, level, [...(mid && t.mid !== null ? [`${mid}`, t.mid] : []), ...(rid && e.p.rid !== undefined ? [`${rid}`, e.p.rid] : [])]);
    if (sender.through) act(s, null, 'hold', e.ssrc, true, true);
  }
  feed(sender);
}
function stopSending(sender, over = false) {
  if (sender.sending) { sender.sending = false; feed(sender); }
  // The numbers of packets go on if it begins again.
  if (over) for (const e of sender.encodings) if (e.way) act(sender.s, e.way, 'unsend', e.ssrc);
}
const NONE = 0xffffffff;
/** Begins or ends to have the track of a sender encoded, as things are now. */
function feed(sender) {
  const { s, t, track: k } = sender, on = !s.closed && sender.sending && t.way?.dtls === 'connected' && k !== null && k.readyState === 'live';
  sender.off?.(); sender.off = null;
  clearInterval(sender.timer); sender.timer = 0;
  if (t.kind === 'audio') {
    const e = sender.encodings[0];
    if (!e.codec) return;
    const tap = on && e.p.active ? trackOf(k).source.tap ?? NONE : NONE, mode = `${tap}/${e.codec.pt}/${e.p.maxBitrate ?? 0}/${e.p.ptime ?? 0}`;
    if (tap === NONE && sender.mode === undefined) return;
    if (mode !== sender.mode) {
      const f = params(e.codec.fmtp);
      act(s, null, 'sound', e.ssrc, tap, e.codec.name.toUpperCase(), e.p.maxBitrate ?? Number(f.maxaveragebitrate ?? 0), f.stereo === '1' ? 2 : 1, (e.p.ptime ?? 20) * 1000);
      sender.mode = tap === NONE ? undefined : mode;
    }
    act(s, null, 'gate', e.ssrc, on && k.enabled);
    if (on) sender.off = watchTrack(k, (what) => { if (what === 'enabled') act(s, null, 'gate', e.ssrc, k.enabled); else if (what === 'ended') feed(sender); });
    return;
  }
  if (!on) return;
  sender.off = watchTrack(k, (what) => { if (what === 'frame') show(sender, false); else if (what === 'enabled') show(sender, true); else if (what === 'ended') feed(sender); });
  sender.timer = setInterval(() => { if (performance.now() - sender.shown > 900) show(sender, true); }, 300);
  show(sender, true);
}
/** The largest picture and the most blocks in a second that the levels of H.264
 * allow (table A-1), as far as the other side does not say otherwise. */
const LEVELS = { 10: [99, 1485], 11: [396, 3000], 12: [396, 6000], 13: [396, 11880], 20: [396, 11880], 21: [792, 19800], 22: [1620, 20250], 30: [1620, 40500], 31: [3600, 108000], 32: [5120, 216000], 40: [8192, 245760], 41: [8192, 245760], 42: [8704, 522240], 50: [22080, 589824], 51: [36864, 983040], 52: [36864, 2073600] };
function limits(c) {
  const p = params(c.fmtp), [fs, mbps] = LEVELS[parseInt((p['profile-level-id'] ?? '42e01f').slice(4), 16)] ?? LEVELS[31];
  return [Number(p['max-fs']) || fs, Number(p['max-mbps']) || mbps];
}
/** Has the picture that a track shows encoded. */
function show(sender, now) {
  const { s, t, track: k } = sender, src = k && trackOf(k).source;
  if (!src?.feed || !src.frames || s.closed) return;
  const time = performance.now(), [w, h] = src.size?.() ?? [src.width, src.height];
  if (!w || !h) return;
  sender.shown = time;
  for (const e of sender.encodings) {
    if (!e.p.active || !e.codec) continue;
    const every = e.p.maxFramerate === undefined ? 0 : 1000 / e.p.maxFramerate;
    if (!now && time - e.last < every - 6 || e.p.maxFramerate === 0) continue;
    let by = e.p.scaleResolutionDownBy ?? 1, rate = e.p.maxFramerate ?? 30;
    const to = e.p.scaleResolutionDownTo;
    if (to) by = Math.max(1, Math.max(w, h) / Math.max(to.maxWidth, to.maxHeight), Math.min(w, h) / Math.min(to.maxWidth, to.maxHeight));
    const most = e.codec.name.toUpperCase() === 'H264' ? limits(e.codec) : null, blocks = () => Math.ceil(w / by / 16) * Math.ceil(h / by / 16);
    if (most) { if (blocks() > most[0]) for (by = Math.max(by, Math.sqrt(w * h / 256 / most[0])); blocks() > most[0]; by *= 1.01); rate = Math.min(rate, most[1] / blocks()); if (!now && time - e.last < 1000 / rate - 6) continue; }
    const [x, y] = [Math.max(2, Math.floor(w / by)), Math.max(2, Math.floor(h / by))];
    { const step = Math.max(every, most ? 1000 / rate : 0); e.last = step && time - e.last < step * 2 ? e.last + step : time; }
    const wanted = Math.min(e.p.maxBitrate ?? 1e8, t.used.bits || 1e8, Math.max(100000, Math.min(8e6, x * y * 2.7 + 100000)), (t.way.rate ?? 1e8) / sender.encodings.length);
    e.target = Math.round(wanted);
    if (act(s, null, 'picture', e.ssrc, src.feed, !k.enabled, e.codec.name.toUpperCase(), x, y, e.target, rate, layersOf(e.codec, e.p.scalabilityMode))) e.size = [x & ~1, y & ~1];
  }
}

/** Puts a candidate of ours into a section. */
function addLine(m, c) {
  (m.found ??= []).push(`a=${c.candidate}`);
  // The first line says one of them for those who know nothing of this.
  if (m.port === 9 || c.type !== 'host' && m.port !== 0) { m.port = c.port; if (c.address && !c.address.includes(':') && !c.address.endsWith('.local')) m.lines[0] = `c=IN IP4 ${c.address}`; }
}
const loud = (l) => l < 0 || (l & 127) === 127 ? 0 : 10 ** (-(l & 127) / 20);
const NEWS = {
  candidate(s, w, line, url) {
    const i = s.lines.findIndex((l) => l.mid === w.mid), d = s.pendingLocal ?? s.currentLocal;
    if (i < 0 || !d?.d.media[i]) return;
    const c = candidate({ candidate: line, sdpMid: w.mid, sdpMLineIndex: i, usernameFragment: w.ufrag }, true);
    if (url) c.url = url;
    const o = out.RTCIceCandidate(c);
    w.locals.push(o);
    w.lines = w.lines?.of === w.ufrag ? w.lines : Object.assign([], { of: w.ufrag });
    w.lines.push(c);
    const add = (d) => { if (d?.d.media[i]) { addLine(d.d.media[i], c); d.o = undefined; } };
    add(d); if (d !== s.currentLocal && s.currentLocal && meaning(s.currentLocal.d, s.currentLocal.d.media[i] ?? { lines: [], formats: [] }).ufrag === w.ufrag) add(s.currentLocal);
    fire(s.o, 'RTCPeerConnectionIceEvent', 'icecandidate', { candidate: o, url: url ?? null });
  },
  gathered(s, w) {
    const i = s.lines.findIndex((l) => l.mid === w.mid), d = s.pendingLocal ?? s.currentLocal;
    if (i < 0) { w.gather = 'complete'; return; }
    if (d?.d.media[i]) { (d.d.media[i].found ??= []).push('a=end-of-candidates'); d.o = undefined; }
    fire(s.o, 'RTCPeerConnectionIceEvent', 'icecandidate', { candidate: out.RTCIceCandidate(candidate({ candidate: '', sdpMid: w.mid, sdpMLineIndex: i, usernameFragment: w.ufrag })) });
    const { ufrag } = w;
    task(() => {
      if (s.closed || w.over || w.ufrag !== ufrag || w.gather === 'complete') return;
      w.gather = 'complete';
      const l = waysOf(s), all = l.every((x) => x.gather === 'complete');
      // Both say so before anybody is told.
      const was = s.iceGatheringState;
      if (all) s.iceGatheringState = 'complete';
      N.fire(w.iceO, 'gatheringstatechange');
      if (all && was !== 'complete' && !s.closed) { N.fire(s.o, 'icegatheringstatechange'); if (!s.closed) fire(s.o, 'RTCPeerConnectionIceEvent', 'icecandidate', { candidate: null }); }
    });
  },
  ice(s, w, state) {
    if (state === 'completed') state = 'connected';
    // Another candidate may still come, so it is not over yet.
    if (state === 'failed' && w.ice === 'checking' && !w.ended) { state = 'disconnected'; setTimeout(() => { if (!s.closed && !w.over && w.ice === 'disconnected') NEWS.ice(s, w, 'failed'); }, 5000); }
    // A new name for the same way does not break it.
    if (w.over || w.apart || w.ice === state || state === 'checking' && w.ice !== 'new' && w.ice !== 'failed') return;
    w.ice = state; updateStates(s, () => N.fire(w.iceO, 'statechange')); },
  selected(s, w, a, b) {
    const made = (line, l) => { const c = candidate({ candidate: line.replace(' ufrag  ', ` ufrag ${l === w.locals ? w.ufrag : w.far?.[0]} `), sdpMid: w.mid, sdpMLineIndex: s.lines.findIndex((x) => x.mid === w.mid), usernameFragment: l === w.locals ? w.ufrag : w.far?.[0] ?? null }, true); return l.map((o) => out.RTCIceCandidate.of(o)).some((o) => o.port === c.port && o.type === c.type) ? l.find((o) => { const x = out.RTCIceCandidate.of(o); return x.port === c.port && x.type === c.type; }) : out.RTCIceCandidate(c.type === 'prflx' && l === w.remotes ? { ...c, candidate: '', address: null, relatedAddress: null } : c); };
    w.pair = [made(a, w.locals), made(b, w.remotes)]; w.pairO = undefined;
    N.fire(w.iceO, 'selectedcandidatepairchange');
  },
  error(s, w, url, errorCode, errorText) { fire(s.o, 'RTCPeerConnectionIceErrorEvent', 'icecandidateerror', { address: w.locals.length ? '0.0.0.x' : null, port: w.locals.length ? out.RTCIceCandidate.of(w.locals[0]).port : 0, url, errorCode, errorText }); },
  role(s, w, r) { w.role = r ? 'controlling' : 'controlled'; },
  dtls(s, w, state) {
    if (w.over || w.apart || w.dtls === state) return;
    if (state === 'mistaken') { w.mistaken = true; return; }
    if (state === 'closed' && w.dtls === 'connecting') state = 'failed';
    w.dtls = state;
    if (state === 'failed') fire(w.dtlsO, 'RTCErrorEvent', 'error', { error: w.mistaken ? newError('fingerprint-failure', 'The certificate of the peer has another fingerprint.') : newError('dtls-failure', 'The DTLS handshake failed.') });
    updateStates(s, () => {
      N.fire(w.dtlsO, 'statechange');
      if (state === 'connected') for (const t of s.transceivers) if (t.way === w) feed(t.sender);
    });
    if (state === 'closed' && s.sctp?.way === w) NEWS.sctp(s, w, false, true);
  },
  certificate(s, w, bytes) { w.certificates.push(bytes); },
  heard(s, w, ear, ssrc) { const r = s.ears.get(ear); if (!r) return; r.ssrcs.add(ssrc); if (r.t.receives && !r.t.stopped) muteTrack(r.track, false); },
  key(s, w, ssrc) { const t = s.senders.get(ssrc); if (!t) return; t.through?.wanted?.(t.encodings.find((e) => e.ssrc === ssrc)?.p.rid); show(t, true); },
  rate(s, w, r) { w.rate = Math.max(r, 50000); },
  bye(s, w, ear) { const r = s.ears.get(ear); if (!r || !r.t.receives || r.t.stopped) return; r.ssrcs.add(0); muteTrack(r.track, true); beginReceiver(r); },
  out(s, w, ssrc, data, time, key, width, height, level) {
    const x = s.senders.get(ssrc), e = x?.encodings.find((e) => e.ssrc === ssrc);
    if (!e) return;
    if (!x.through) { act(s, e.way, 'frame', ssrc, data, time, key, width, height, level); return; }
    const video = x.t.kind === 'video';
    if (video && key) x.through.keyed?.(e.p.rid);
    e.sizes = [width, height, level];
    x.through.frame(video ? key ? 'key' : 'delta' : undefined, { ...(video ? { dependencies: [], height, spatialIndex: 0, temporalIndex: 0, timestamp: Math.round(time * 1000 / 90), width } : { audioLevel: loud(level) }),
      contributingSources: [], mimeType: `${x.t.kind}/${e.codec.name}`, payloadType: e.codec.pt, rtpTimestamp: time, synchronizationSource: ssrc }, data);
  },
  in(s, w, ear, data, time, key, width, height, pt, ssrc, seq, level, ...csrcs) {
    const x = s.ears.get(ear);
    if (!x) return;
    x.sizes = [width, height, pt];
    if (!x.through) { act(s, null, 'decode', ear, data, time, key, width, height, pt); return; }
    const video = x.t.kind === 'video', c = x.t.used?.hears.find((c) => c.pt === pt), e = x;
    x.through.frame(video ? key ? 'key' : 'delta' : undefined, { ...(video ? { height, spatialIndex: 0, temporalIndex: 0, timestamp: Math.round(time * 1000 / 90), width } : { ...(level >= 0 ? { audioLevel: loud(level) } : {}), sequenceNumber: seq << 16 >> 16 }),
      contributingSources: csrcs, mimeType: `${x.t.kind}/${c?.name ?? ''}`, payloadType: pt, receiveTime: epoch(), rtpTimestamp: time, synchronizationSource: ssrc }, data);
  },
  sctp(s, w, open, broken) {
    const c = s.sctp;
    if (!c || c.state === 'closed') return;
    if (open) {
      c.state = 'connected'; c.maxChannels = 65535;
      N.fire(c.o, 'statechange');
      const l = s.fresh; s.fresh = [];
      for (const d of l) openChannel(s, d);
      return;
    }
    c.state = 'closed';
    N.fire(c.o, 'statechange');
    for (const d of [...s.channels.values(), ...s.fresh]) closeChannel(d, broken !== false || true);
  },
  channel(s, w, id, label, protocol, unordered, life, again, priority) {
    const d = madeChannel(s, { id, label, protocol, ordered: !unordered, maxPacketLifeTime: life, maxRetransmits: again, negotiated: false, priority, readyState: 'open', early: [] });
    s.channels.set(id, d);
    fire(s.o, 'RTCDataChannelEvent', 'datachannel', { channel: d.o });
    task(() => { if (d.readyState === 'open') happen(d, 'open'); for (const f of d.early) f(); d.early = null; });
  },
  open(s, w, id) { const d = s.channels.get(id); if (d?.readyState === 'connecting') { happen(d, 'most', d.back.most()); happen(d, 'open'); } },
  message(s, w, id, data) { const d = s.channels.get(id), go = () => happen(d, 'message', data); if (d) d.early ? d.early.push(go) : go(); },
  waiting(s, w, id, bytes) { const d = s.channels.get(id); if (d) happen(d, 'waiting', bytes); },
  closed(s, w, id) {
    const d = s.channels.get(id);
    if (!d) return;
    const go = () => {
      if (d.readyState === 'open') { act(s, s.sctp?.way, 'shut', id); happen(d, 'closing'); }
      closeChannel(d, false);
    };
    if (d.early) d.early.push(go); else go();
  },
  stats(s, w, ask, ...l) { const f = s.asks.get(ask); if (f) f(w, l); },
};

function close(s) {
  if (s.closed) return;
  s.closed = true;
  s.signalingState = 'closed';
  for (const t of s.transceivers) { stopSending(t.sender, true); if (!t.stopped) { t.stopped = t.stopping = true; t.currentDirection = 'stopped'; t.direction = 'stopped'; endTrack(t.receiver.track, false); } for (const x of [t.sender, t.receiver]) x.through?.end(); }
  for (const d of [...s.channels.values(), ...s.fresh]) happen(d, 'gone');
  if (s.sctp) s.sctp.state = 'closed';
  for (const w of s.all) { if (!w.over) act(s, w, 'stop'); w.over = true; w.ice = w.dtls = 'closed'; }
  s.iceConnectionState = s.connectionState = 'closed';
  setTimeout(() => { N.rtcEnd(s.id); captureSinks.delete(s.id); for (const f of s.asks.values()) f(null, null); }, 200);
}

// ---- senders, receivers, transceivers ------------------------------------

const PRIORITY = among(['very-low', 'low', 'medium', 'high'], 'RTCPriorityType');
const CODEC = [['channels', ushort], ['clockRate', uint, REQUIRED], ['mimeType', str, REQUIRED], ['sdpFmtpLine', str]];
const readCodec = (v) => read(v, 'RTCRtpCodec', CODEC);
const ENCODING = [['active', flag, true], ['adaptivePtime', flag, false], ['codec', readCodec], ['maxBitrate', uint], ['maxFramerate', dbl], ['networkPriority', PRIORITY], ['priority', PRIORITY], ['ptime', uint], ['rid', str], ['scalabilityMode', str], ['scaleResolutionDownBy', dbl],
  ['scaleResolutionDownTo', (v) => read(v, 'RTCResolutionRestriction', [['maxHeight', uint], ['maxWidth', uint]])]];
const readEncoding = (v) => read(v, 'RTCRtpEncodingParameters', ENCODING);
const sameCodec = (kind, c, w) => `${kind}/${c.name}`.toLowerCase() === w.mimeType.toLowerCase() && c.clock === w.clockRate && (kind !== 'audio' || w.channels === undefined || (c.channels || 1) === w.channels) && (w.sdpFmtpLine === undefined || Object.entries(params(w.sdpFmtpLine)).every(([k, v]) => k === 'profile-level-id' || c.name === 'AV1' || !['packetization-mode', 'profile-id', 'profile'].includes(k) || params(c.fmtp)[k] === v));
/** The ways of having layers that there are, and how many of them in time
 * can be made with a codec. */
const MODES = /^(L1T[123]|[LS][23]T[123]h?|L[23]T[123]_KEY|L[23]T2_KEY_SHIFT)$/, layersOf = (c, mode) => mode && c && /^(VP8|H264)$/i.test(c.name) ? Number(/^L1T([123])$/.exec(mode)?.[1] ?? 1) : 1;
function checkEncodings(kind, l, first) {
  l = l.map((e) => ({ ...e }));
  const rids = l.map((e) => e.rid);
  if (first) {
    if (l.length > 1 && rids.includes(undefined) && rids.some((r) => r !== undefined)) throw new TypeError('Missing rid.');
    for (const r of rids) if (r !== undefined && !/^[a-z0-9]{1,16}$/i.test(r)) throw new TypeError('Invalid RID value provided.');
    if (rids[0] !== undefined && new Set(rids).size !== rids.length) throw new TypeError('Duplicate RID.');
  }
  for (const e of l) {
    if (kind === 'audio') { delete e.scaleResolutionDownBy; delete e.maxFramerate; delete e.scaleResolutionDownTo; delete e.scalabilityMode; }
    else { delete e.ptime; delete e.adaptivePtime; }
    if (e.codec && !tableOf(kind).some((c) => !c.seen && c.name !== 'rtx' && sameCodec(kind, c, e.codec))) throw first ? error('OperationError', 'Unsupported codec.') : error('InvalidModificationError', 'Unsupported codec.');
    if (e.scaleResolutionDownBy !== undefined && e.scaleResolutionDownBy < 1) throw new RangeError('scaleResolutionDownBy must be >= 1.0');
    if (e.maxFramerate !== undefined && e.maxFramerate < 0) throw new RangeError('maxFramerate must be >= 0.0');
    if (e.scaleResolutionDownTo && !(e.scaleResolutionDownTo.maxWidth > 0 && e.scaleResolutionDownTo.maxHeight > 0)) throw first ? error('OperationError', 'scaleResolutionDownTo must be positive.') : error('InvalidModificationError', 'scaleResolutionDownTo must be positive.');
    if (e.scalabilityMode !== undefined && (!MODES.test(e.scalabilityMode) || e.codec && !/^L1T1$/.test(e.scalabilityMode) && !(/^L1T/.test(e.scalabilityMode) && /VP8|H264/i.test(e.codec.mimeType)))) throw error('OperationError', `Unsupported scalabilityMode ${e.scalabilityMode}.`);
  }
  if (kind === 'video') {
    const to = l.filter((e) => e.active && e.scaleResolutionDownTo).length;
    if (to && to !== l.filter((e) => e.active).length) throw first ? error('OperationError', 'If a resolution is specified on any encoding then it must be specified on all encodings.') : error('InvalidModificationError', 'If a resolution is specified on any encoding then it must be specified on all encodings.');
  }
  if (first && kind === 'audio' && l.length > 1) l.length = 1;
  if (first && kind === 'video') {
    if (l.length > 10) l.length = 10;
    if (l.length === 1) delete l[0].rid;
    const none = l.every((e) => e.scaleResolutionDownBy === undefined && !e.scaleResolutionDownTo);
    l.forEach((e, i) => { if (!e.scaleResolutionDownTo) e.scaleResolutionDownBy ??= none ? 2 ** (l.length - 1 - i) : 1; });
  }
  if (first && kind === 'audio' && l.length === 1) delete l[0].rid;
  return l;
}
const newEncoding = (p) => ({ p, ssrc: randomNumber(), again: randomNumber(), last: -1e9, codec: null, way: null, size: null });
function newTransceiver(s, kind, k, { direction: dir, streams = [], encodings = [], id }) {
  const t = { s, kind, mid: null, line: null, direction: dir, currentDirection: null, stopping: false, stopped: false, wants: [], extensions: EXTENSIONS[kind].map(([uri, id]) => ({ uri, id, direction: 'sendrecv' })), fired: false, receives: false, sent: false, added: false, byRemote: false, way: null, used: null };
  if (!encodings.length) encodings = [kind === 'video' ? { active: true, scaleResolutionDownBy: 1 } : { active: true }];
  const sender = t.sender = { s, t, track: null, streams, label: k?.id ?? uuid(), encodings: encodings.map(newEncoding), sending: false, shown: 0, asked: null, ids: [0, 0, 0], transform: null, through: null, dtmf: null };
  sender.o = out.RTCRtpSender(sender);
  for (const e of sender.encodings) s.senders.set(e.ssrc, sender);
  const source = { kind, label: `remote ${kind}`, remote: true, muted: true };
  if (kind === 'audio') [source.tap] = N.audio(['tap']);
  else {
    source.feed = N.feedNew(); source.frames = 0;
    captureSinks.set(source.feed, () => { const v = N.feedTake(source.feed); if (v && t.receives !== false) { source.time = N.rtcCodec(s.id, false, receiver.ear)?.[8]; tellFrame(source, v); } });
    source.stop = () => { captureSinks.delete(source.feed); N.feedDrop(source.feed); };
  }
  const receiver = t.receiver = { s, t, track: makeTrack(source, { muted: true, ...(id && id !== '-' ? { id } : {}) }), source, streams: [], ear: ++s.ask + 1000, ssrcs: new Set(), jitterBufferTarget: null, transform: null, through: null };
  receiver.o = out.RTCRtpReceiver(receiver);
  s.ears.set(receiver.ear, receiver);
  t.o = out.RTCRtpTransceiver(t);
  if (k) setTrack(sender, k);
  s.transceivers.push(t);
  return t;
}
function beginReceiver(r) {
  // What was heard before says nothing when it begins again.
  if (r.ssrcs.size && r.track.muted && !r.timer) {
    const from = Date.now();
    r.timer = setInterval(() => {
      const l = N.rtcSources(r.s.id, r.ear) ?? [], on = l.length && Date.now() - l[2] > from;
      if (!on && r.t.receives && !r.s.closed && !r.t.stopped) return;
      clearInterval(r.timer); r.timer = 0;
      if (on && r.t.receives) muteTrack(r.track, false);
    }, 30);
  }
  if (r.begun) return; r.begun = true; act(r.s, null, 'sink', r.ear, r.source.tap ?? null, r.source.feed ?? null); if (r.through) act(r.s, null, 'hold', r.ear, false, true); }
function setTrack(sender, k) {
  // What was heard so far belongs to the track that was there.
  if (sender.track !== k && sender.t.kind === 'audio') sender.passed = N.rtcCodec(sender.s.id, true, sender.encodings[0].ssrc)?.slice(2) ?? [];
  sender.track = k; feed(sender);
}
const paramsOf = (kind, u, dir) => ({ codecs: (dir ? u?.codecs : u?.hears)?.map((c) => shown(kind, c, c.pt)) ?? [], headerExtensions: u?.extensions.map((x) => ({ uri: x.uri, id: x.id, encrypted: false })) ?? [] });
const wayOf = (t) => t.line?.shown && t.line.way ? t.line.way.dtlsO : null;

how.RTCRtpSender = {
  transport: ({ s, t }) => t.stopped && !s.closed ? null : wayOf(t),
  'transform='(v, x) { return setTransform(x, v); },
  dtmf: (x) => x.t.kind === 'audio' ? x.dtmf ??= newTones(x) : null,
  getCapabilities: (_, kind) => capabilities(kind, true),
  getParameters(x) {
    const { s, t } = x;
    if (!x.asked) {
      x.asked = { transactionId: uuid(), encodings: x.encodings.map((e) => ({ ...e.p, ...(e.p.codec ? { codec: { ...e.p.codec } } : {}) })) };
      task(() => { x.asked = null; });
    }
    const p = paramsOf(t.kind, t.used, true);
    return { transactionId: x.asked.transactionId, encodings: x.asked.encodings.map((e) => ({ ...e })), ...p, rtcp: { cname: s.cname, reducedSize: true }, ...(x.preference ? { degradationPreference: x.preference } : {}) };
  },
  setParameters(x, parameters, options = undefined) {
    const { s, t } = x, d = read(parameters, 'RTCRtpSendParameters', [['codecs', listOf((v) => read(v, 'RTCRtpCodecParameters', [...CODEC, ['payloadType', octet, REQUIRED]]), 'codecs'), REQUIRED], ['degradationPreference', among(['maintain-framerate', 'maintain-resolution', 'balanced', 'maintain-framerate-and-resolution'], 'RTCDegradationPreference')],
      ['encodings', listOf(readEncoding, 'encodings'), REQUIRED], ['headerExtensions', listOf((v) => read(v, 'RTCRtpHeaderExtensionParameters', [['encrypted', flag, false], ['id', ushort, REQUIRED], ['uri', str, REQUIRED]]), 'headerExtensions'), REQUIRED], ['rtcp', (v) => read(v, 'RTCRtcpParameters', [['cname', str], ['reducedSize', flag]]), REQUIRED], ['transactionId', str, REQUIRED]]);
    const o = read(options, 'RTCSetParameterOptions', [['encodingOptions', listOf((v) => read(v, 'RTCEncodingOptions', [['keyFrame', flag, false]]), 'encodingOptions'), []]]);
    const bad = (text) => error('InvalidModificationError', `Failed to execute 'setParameters' on 'RTCRtpSender': ${text}`), sure = (text) => error('InvalidStateError', `Failed to execute 'setParameters' on 'RTCRtpSender': ${text}`);
    if (t.stopping || t.stopped) throw sure('Cannot set parameters on sender whose transceiver is stopped.');
    if (!x.asked) throw sure('getParameters() needs to be called before setParameters().');
    const p = paramsOf(t.kind, t.used, true), plain = (v) => JSON.stringify(v, (_, w) => w && typeof w === 'object' && !Array.isArray(w) ? Object.fromEntries(Object.keys(w).sort().map((k) => [k, w[k]])) : w);
    if (d.encodings.length !== x.encodings.length || d.encodings.some((e, i) => e.rid !== x.encodings[i].p.rid) || d.transactionId !== x.asked.transactionId) throw bad('Read-only field modified in setParameters().');
    if (plain(d.codecs) !== plain(p.codecs) || plain(d.headerExtensions) !== plain(p.headerExtensions) || plain(d.rtcp) !== plain({ cname: s.cname, reducedSize: true })) throw bad('Read-only field modified in setParameters().');
    if (o.encodingOptions.length && o.encodingOptions.length !== d.encodings.length) throw bad('encodingOptions must be empty or have as many members as encodings.');
    const l = checkEncodings(t.kind, d.encodings, false);
    for (const e of l) if (e.codec && t.used && !t.used.codecs.some((c) => sameCodec(t.kind, c, e.codec))) throw bad('Codec not negotiated.');
    const at = [...x.encodings];
    return new Promise((f) => task(() => {
      l.forEach((e, i) => {
        if (t.kind === 'video' && !e.scaleResolutionDownTo) e.scaleResolutionDownBy ??= 1;
        const was = at[i].p.codec;
        at[i].p = e;
        if (o.encodingOptions[i]?.keyFrame) act(s, null, 'key', at[i].ssrc);
        if (plain(was) !== plain(e.codec)) x.changed = true;
      });
      x.preference = d.degradationPreference;
      if (x.changed && x.sending) { x.changed = false; startSending(t); } else feed(x);
      f();
    }));
  },
  replaceTrack(x, k) {
    if (k !== null) track(k);
    const { s, t } = x;
    if (k && k.kind !== t.kind) throw new TypeError(`Failed to execute 'replaceTrack' on 'RTCRtpSender': The track kind is not ${t.kind}.`);
    if (s.closed) throw closed("Failed to execute 'replaceTrack' on 'RTCRtpSender'");
    return chain(s, async () => {
      if (t.stopping || t.stopped) throw error('InvalidStateError', "Failed to execute 'replaceTrack' on 'RTCRtpSender': The transceiver is stopped.");
      await later(s);
      setTrack(x, k);
    });
  },
  setStreams(x, ...l) { l.forEach(stream); if (x.s.closed) throw closed("Failed to execute 'setStreams' on 'RTCRtpSender'"); x.streams = streamIds(l); updateNeeds(x.s); },
  getStats: (x) => stats(x.s, x),
  createEncodedStreams(x) { return encodedStreams(x, true); },
};
function sources(r, other) {
  const l = N.rtcSources(r.s.id, r.ear) ?? [], o = [];
  for (let i = 0; i < l.length; i += 5) if (!!l[i] === other) o.push({ ...(l[i + 3] >= 0 && r.t.kind === 'audio' ? { audioLevel: l[i + 3] === 127 ? 0 : 10 ** (-l[i + 3] / 20) } : {}), rtpTimestamp: l[i + 4], source: l[i + 1], timestamp: epoch() - l[i + 2] });
  return o.sort((a, b) => b.timestamp - a.timestamp);
}
how.RTCRtpReceiver = {
  transport: ({ t }) => t.stopped ? null : wayOf(t),
  'transform='(v, x) { return setTransform(x, v); },
  'jitterBufferTarget='(v) { if (v === null || v === undefined) return null; v = dbl(v); if (v < 0 || v > 4000) throw new RangeError(`Failed to set the 'jitterBufferTarget' property on 'RTCRtpReceiver': ${v} is outside of the range [0, 4000].`); return v; },
  'playoutDelayHint='(v) { return v === null ? null : dbl(v); },
  playoutDelayHint: (x) => x.playoutDelayHint ?? null,
  getCapabilities: (_, kind) => capabilities(kind, false),
  getParameters: ({ t }) => ({ ...paramsOf(t.kind, t.used, false), rtcp: { reducedSize: !!t.used } }),
  getContributingSources: (r) => sources(r, true), getSynchronizationSources: (r) => sources(r, false),
  getStats: (x) => stats(x.s, x),
  createEncodedStreams(x) { return encodedStreams(x, false); },
};
how.RTCRtpTransceiver = {
  sender: (t) => t.sender.o, receiver: (t) => t.receiver.o, direction: (t) => t.stopping ? 'stopped' : t.direction, stopped: (t) => t.stopped,
  'direction='(v, t) {
    v = `${v}`;
    if (v === 'stopped') throw new TypeError("Failed to set the 'direction' property on 'RTCRtpTransceiver': The provided value 'stopped' is not a valid enum value of type RTCRtpTransceiverDirection.");
    if (!DIRECTIONS.includes(v)) return;
    if (t.s.closed || t.stopping) throw error('InvalidStateError', "Failed to set the 'direction' property on 'RTCRtpTransceiver': The transceiver is stopped.");
    if (t.direction === v) return;
    t.direction = v; updateNeeds(t.s);
  },
  stop(t) {
    if (t.s.closed) throw closed("Failed to execute 'stop' on 'RTCRtpTransceiver'");
    if (t.stopping) return;
    t.stopping = true; stopSending(t.sender, true); task(() => endReceiver(t.receiver)); t.direction = 'inactive';
    updateNeeds(t.s);
  },
  setCodecPreferences(t, l) {
    l = listOf(readCodec, 'codecs')(l);
    const own = tableOf(t.kind), keys = [];
    for (const c of l) {
      const rtx = c.mimeType.toLowerCase() === 'video/rtx' && t.kind === 'video' && c.clockRate === 90000 && c.sdpFmtpLine === undefined, found = rtx ? { key: 'RTX' } : own.find((o) => o.name !== 'rtx' && `${t.kind}/${o.name}`.toLowerCase() === c.mimeType.toLowerCase() && o.clock === c.clockRate && (t.kind === 'video' ? c.channels === undefined : (o.channels || 1) === (c.channels ?? 1)) && (o.fmtp ?? '') === (c.sdpFmtpLine ?? ''));
      if (!found) throw error('InvalidModificationError', "Failed to execute 'setCodecPreferences' on 'RTCRtpTransceiver': Invalid codec preferences: Missing codec from codec capabilities.");
      if (!keys.includes(found.key)) keys.push(found.key);
    }
    if (l.length && !l.some((c) => isMedia({ name: c.mimeType.split('/')[1] ?? '' }))) throw error('InvalidModificationError', "Failed to execute 'setCodecPreferences' on 'RTCRtpTransceiver': Invalid codec preferences: codec list must have a non RTX, RED or FEC entry.");
    t.wants = keys;
  },
  getHeaderExtensionsToNegotiate: (t) => t.extensions.map((x) => ({ uri: x.uri, direction: x.direction })),
  setHeaderExtensionsToNegotiate(t, l) {
    l = listOf((v) => read(v, 'RTCRtpHeaderExtensionCapability', [['direction', among([...DIRECTIONS, 'stopped'], 'RTCRtpTransceiverDirection'), REQUIRED], ['uri', str, REQUIRED]]), 'extensions')(l);
    const bad = (text) => error('InvalidModificationError', `Failed to execute 'setHeaderExtensionsToNegotiate' on 'RTCRtpTransceiver': ${text}`);
    if (l.length !== t.extensions.length) throw bad('Size of extensions to negotiate does not match capabilities.');
    l.forEach((x, i) => { if (x.uri !== t.extensions[i].uri) throw bad('Reordering extensions is not allowed.'); if (x.uri === MID && x.direction !== 'sendrecv') throw bad('Attempted to stop a mandatory extension.'); });
    l.forEach((x, i) => { t.extensions[i].direction = x.direction; });
  },
  getNegotiatedHeaderExtensions: (t) => t.extensions.map((x) => ({ uri: x.uri, direction: t.used?.extensions.find((o) => o.uri === x.uri) ? x.direction : 'stopped' })),
};

// ---- data channels -------------------------------------------------------

const CHANNEL = [['id', ushort], ['maxPacketLifeTime', ushort], ['maxRetransmits', ushort], ['negotiated', flag, false], ['ordered', flag, true], ['priority', PRIORITY, 'low'], ['protocol', (v) => `${v}`.toWellFormed(), '']];
const PRIORITIES = { 'very-low': 128, low: 256, medium: 512, high: 1024 }, bytesIn = (t) => new global.TextEncoder().encode(t).length;
/** A channel of a connection. */
function madeChannel(s, d) {
  return d = newChannel({ s, number: s.made = (s.made ?? 0) + 1, early: null, ...d, back: {
    most: () => s.sctp?.maxMessageSize ?? 262144,
    say: (v) => act(s, s.sctp?.way, 'say', d.id, typeof v === 'string', v),
    shut(was) {
      if (was === 'connecting') { const i = s.fresh.indexOf(d); if (i >= 0) s.fresh.splice(i, 1); if (i >= 0 || d.id === null) { task(() => closeChannel(d, false)); return; } }
      act(s, s.sctp?.way, 'shut', d.id);
    },
  } });
}
function createChannel(s, label, init) {
  const what = "Failed to execute 'createDataChannel' on 'RTCPeerConnection'";
  label = `${label}`.toWellFormed();
  const d = read(init, 'RTCDataChannelInit', CHANNEL);
  if (s.closed) throw closed(what);
  if (bytesIn(label) > 65535) throw new TypeError(`${what}: RTCDataChannel label is too long`);
  if (bytesIn(d.protocol) > 65535) throw new TypeError(`${what}: RTCDataChannel protocol is too long`);
  if (d.negotiated && d.id === undefined) throw new TypeError(`${what}: negotiated is true but id is null or undefined`);
  if (d.maxPacketLifeTime !== undefined && d.maxRetransmits !== undefined) throw new TypeError(`${what}: Both maxPacketLifeTime and maxRetransmits are set.`);
  if (d.negotiated && d.id === 65535) throw new TypeError(`${what}: RTCDataChannel cannot have id > 65534`);
  if (d.negotiated && (s.channels.has(d.id) || s.fresh.some((x) => x.id === d.id))) throw error('OperationError', `${what}: RTCDataChannel creation failed.`);
  const c = madeChannel(s, { label, protocol: d.protocol, ordered: d.ordered, maxPacketLifeTime: d.maxPacketLifeTime ?? null, maxRetransmits: d.maxRetransmits ?? null, negotiated: d.negotiated, id: d.negotiated ? d.id : null, priority: PRIORITIES[d.priority], readyState: 'connecting' });
  const first = !s.wantsChannels;
  s.wantsChannels = true;
  if (c.id !== null) s.channels.set(c.id, c);
  numberChannel(s, c);
  if (s.sctp?.state === 'connected') task(() => { if (!s.closed && c.readyState === 'connecting') openChannel(s, c); }); else s.fresh.push(c);
  if (first) updateNeeds(s);
  return c.o;
}
function numberChannel(s, c) {
  if (c.id !== null || !s.sctp || s.sctp.way.client === null) return;
  // Those who began the handshake have the even ones (RFC 8832 §6).
  let id = s.sctp.way.client ? 0 : 1;
  while (s.channels.has(id)) id += 2;
  if (id > 65534) { task(() => closeChannel(c, true)); return; }
  happen(c, 'id', id); s.channels.set(id, c);
}
function openChannel(s, c) {
  if (c.readyState !== 'connecting') return;
  numberChannel(s, c);
  if (c.id === null) return;
  act(s, s.sctp.way, 'open', c.id, c.label, c.protocol, !c.ordered, c.maxPacketLifeTime, c.maxRetransmits, c.negotiated, c.priority);
}
function closeChannel(d, broken) {
  if (d.readyState === 'closed') return;
  if (d.s.channels.get(d.id) === d) d.s.channels.delete(d.id);
  happen(d, 'close', broken, () => new global.RTCErrorEvent('error', { error: newError('sctp-failure', 'User-Initiated Abort, reason=Close called', { sctpCauseCode: 12 }) }));
}

// ---- tones ---------------------------------------------------------------

function newTones(x) { const d = { x, toneBuffer: '', duration: 100, gap: 70, timer: 0 }; d.o = out.RTCDTMFSender(d); return d.o; }
const canInsert = ({ x: { s, t } }) => !s.closed && !t.stopping && sends(t.currentDirection ?? 'inactive') && !!t.sender.track && !!t.used?.codecs.some((c) => /^telephone-event$/i.test(c.name));
how.RTCDTMFSender = {
  canInsertDTMF: canInsert,
  insertDTMF(d, tones, duration = 100, gap = 70) {
    tones = `${tones}`; duration >>>= 0; gap >>>= 0;
    const { t } = d.x;
    if (t.stopping || !canInsert(d)) throw error('InvalidStateError', "Failed to execute 'insertDTMF' on 'RTCDTMFSender': The 'canInsertDTMF' attribute is false: this sender cannot send DTMF.");
    if (/[^0-9a-dA-D#*,]/.test(tones)) throw error('InvalidCharacterError', "Failed to execute 'insertDTMF' on 'RTCDTMFSender': Illegal characters in InsertDTMF tone argument");
    d.toneBuffer = tones.toUpperCase(); d.duration = Math.min(6000, Math.max(40, duration)); d.gap = Math.max(30, gap);
    if (d.timer || !tones) return;
    const next = () => {
      d.timer = 0;
      if (!canInsert(d)) return;
      const tone = d.toneBuffer[0] ?? '';
      if (tone) { d.toneBuffer = d.toneBuffer.slice(1); d.timer = setTimeout(next, tone === ',' ? 2000 : d.duration + d.gap); }
      fire(d.o, 'RTCDTMFToneChangeEvent', 'tonechange', { tone });
    };
    d.timer = setTimeout(next, 0);
  },
};

// ---- numbers about all this ----------------------------------------------

/** The numbers about what a sender is given, which go with the track. */
function mediaOf(s, sender, e, put) {
  const k = sender.track, { kind } = k, src = trackOf(k).source, all = s.media ??= new Map();
  let m = all.get(k.id);
  if (!m) all.set(k.id, m = { n: all.size + 1, level: 0, energy: 0, length: 0 });
  if (kind === 'audio') {
    const [, level = 0, energy = 0, length = 0] = N.rtcCodec(s.id, true, e.ssrc) ?? [], [e0 = 0, l0 = 0] = sender.passed ?? [];
    if (m.of !== sender) { m.of = sender; m.before = [m.energy, m.length]; }
    if (length - l0 > 0.1 || !m.length) m.level = length > l0 ? level : 0;
    m.energy = m.before[0] + Math.max(0, energy - e0); m.length = m.before[1] + Math.max(0, length - l0);
  }
  return put('media-source', `S${kind[0].toUpperCase()}${m.n}`, { trackIdentifier: k.id, kind, ...(kind === 'audio' ? { audioLevel: m.level, totalAudioEnergy: m.energy, totalSamplesDuration: m.length } : { width: src.width, height: src.height, frames: src.frames ?? 0, framesPerSecond: Math.min(src.rate ?? 30, 60) }) });
}
async function stats(s, only) {
  const l = s.closed && only ? [] : [...new Set(s.lines.filter((x) => x.way && !x.off && (x.shown || x.way.used)).map((x) => x.way))], told = new Map();
  if (!s.closed && l.length) await new Promise((f) => {
    const id = ++s.ask;
    let left = l.length;
    const over = setTimeout(f, 1000);
    s.asks.set(id, (w, v) => { if (w) told.set(w, v); if (!w || !--left) { clearTimeout(over); s.asks.delete(id); f(); } });
    for (const w of l) act(s, w, 'stats', id);
  });
  else await new Promise((f) => task(f));
  const r = new Map(), timestamp = epoch(), put = (type, id, d) => { const o = { id, timestamp, type }; for (const k in d) if (d[k] !== undefined && d[k] !== null) o[k] = d[k]; r.set(id, o); return id; };
  put('peer-connection', 'P', { dataChannelsOpened: s.opened ?? [...s.channels.values()].filter((c) => c.readyState === 'open').length, dataChannelsClosed: 0 });
  for (const d of new Set([...s.channels.values(), ...s.fresh])) put('data-channel', `D${d.number}`, { label: d.label, protocol: d.protocol, dataChannelIdentifier: d.id, state: d.readyState, messagesSent: d.sent[0], bytesSent: d.sent[1], messagesReceived: d.got[0], bytesReceived: d.got[1] });
  const print = (c, issuer) => put('certificate', `CF${c.print}`, { fingerprint: c.print, fingerprintAlgorithm: 'sha-256', base64Certificate: global.btoa(String.fromCharCode(...c.bytes)), issuerCertificateId: issuer });
  const seen = new Map();
  for (const w of l) {
    const v = told.get(w)?.[0] ?? [], T = `T${String(w.n).padStart(2, '0')}`, profile = told.get(w)?.[1];
    const near = (o, kind) => { const c = out.RTCIceCandidate.of(o), id = `I${kind === 'local-candidate' ? '' : 'r'}${w.n}-${c.foundation}-${c.port}-${c.type}`; return put(kind, id, { transportId: T, address: /\.local$/.test(c.address) ? null : c.address, port: c.port, protocol: c.protocol, candidateType: c.type, priority: c.priority, foundation: c.foundation, relatedAddress: c.relatedAddress, relatedPort: c.relatedPort, usernameFragment: c.usernameFragment, url: c.url, isRemote: kind !== 'local-candidate', ip: c.address, networkType: kind === 'local-candidate' ? 'ethernet' : undefined }); };
    for (const o of w.locals) near(o, 'local-candidate');
    for (const o of w.remotes) near(o, 'remote-candidate');
    let pair;
    if (w.pair) {
      const a = near(w.pair[0], 'local-candidate'), b = near(w.pair[1], 'remote-candidate');
      pair = put('candidate-pair', `CP${a}_${b}`, { transportId: T, localCandidateId: a, remoteCandidateId: b, state: 'succeeded', nominated: true, writable: true, priority: 0, packetsSent: v[0], packetsReceived: v[1], bytesSent: v[2], bytesReceived: v[3], totalRoundTripTime: v[9] ?? 0, currentRoundTripTime: v[8] ?? 0, availableOutgoingBitrate: v[11] || 300000, requestsReceived: v[5], requestsSent: v[4], responsesReceived: v[7], responsesSent: v[6], consentRequestsSent: v[4], packetsDiscardedOnSend: 0, bytesDiscardedOnSend: 0, lastPacketSentTimestamp: timestamp, lastPacketReceivedTimestamp: timestamp });
    }
    let far;
    for (const c of w.certificates) { const bytes = new Uint8Array(c); far ??= print({ bytes, print: N.rtcPrint(bytes) }); }
    put('transport', T, { packetsSent: v[0] ?? 0, packetsReceived: v[1] ?? 0, bytesSent: v[2] ?? 0, bytesReceived: v[3] ?? 0, iceRole: w.role, iceLocalUsernameFragment: w.ufrag, dtlsState: w.dtls, iceState: w.ice, selectedCandidatePairId: pair, localCertificateId: s.certificate ? print(s.certificate) : undefined, remoteCertificateId: far, tlsVersion: v[13] ? v[13].toString(16).toUpperCase().padStart(4, '0') : undefined, dtlsCipher: w.dtls === 'connected' ? 'TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256' : undefined, dtlsRole: w.client === null ? 'unknown' : w.client ? 'client' : 'server', srtpCipher: profile || undefined, selectedCandidatePairChanges: v[12] ?? 0 });
    seen.set(w, T);
    const rows = told.get(w)?.slice(2) ?? [];
    for (const t of s.transceivers) {
      if (t.way !== w || !t.used) continue;
      const kind = t.kind, codec = (c, dir) => c ? put('codec', `C${dir}${T}_${c.pt}_${c.name}`, { transportId: T, payloadType: c.pt, mimeType: `${kind}/${c.name}`, clockRate: c.clock, channels: kind === 'audio' ? c.channels || 1 : undefined, sdpFmtpLine: c.fmtp }) : undefined;
      if (t.sender.encodings[0].codec && t.sent) {
        const k = t.sender.track, letter = kind[0].toUpperCase();
        t.sender.encodings.forEach((e, i) => {
          const x = rows.find((y) => y[0] === 0 && y[1] === e.ssrc) ?? [], [frames] = N.rtcCodec(s.id, true, e.ssrc) ?? [], id = `O${T}${letter}${e.ssrc}`;
          const media = k ? mediaOf(s, t.sender, e, put) : undefined;
          const now = performance.now(), fps = e.seen && now - e.seen[1] > 50 ? ((x[5] ?? 0) - e.seen[0]) * 1000 / (now - e.seen[1]) : e.fps ?? 0;
          e.seen = [x[5] ?? 0, now]; e.fps = fps;
          const near = put('outbound-rtp', id, { ssrc: e.ssrc, kind, mediaType: kind, transportId: T, codecId: codec(e.codec, 'O'), mid: t.mid, mediaSourceId: media, encodingIndex: kind === 'video' ? i : undefined, rid: e.p.rid, active: e.p.active, packetsSent: x[2] ?? 0, bytesSent: x[3] ?? 0, headerBytesSent: x[4] ?? 0, retransmittedPacketsSent: x[7] ?? 0, retransmittedBytesSent: x[8] ?? 0, nackCount: x[9] ?? 0, targetBitrate: e.target ?? (kind === 'audio' ? 32000 : 0), totalPacketSendDelay: 0,
            remoteId: x[13] ? `R${id}` : undefined, ...(kind === 'video' ? { framesEncoded: frames ?? 0, framesSent: x[5] ?? 0, keyFramesEncoded: x[6] ?? 0, hugeFramesSent: 0, frameWidth: x[11] || undefined, frameHeight: x[12] || undefined, framesPerSecond: fps, qpSum: 0, psnrSum: undefined, totalEncodeTime: 0, totalEncodedBytesTarget: 0, firCount: 0, pliCount: x[10] ?? 0, rtxSsrc: e.again, qualityLimitationReason: 'none', qualityLimitationDurations: { bandwidth: 0, cpu: 0, none: 0, other: 0 }, qualityLimitationResolutionChanges: 0, ...(capturing() ? { encoderImplementation: 'rustium', powerEfficientEncoder: false } : {}), scalabilityMode: e.p.scalabilityMode ?? 'L1T1' } : {}) });
          if (x[13]) put('remote-inbound-rtp', `R${id}`, { ssrc: e.ssrc, kind, transportId: T, codecId: codec(e.codec, 'O'), localId: near, packetsLost: x[15], jitter: x[16] / e.codec.clock, fractionLost: x[14], roundTripTime: x[17] >= 0 ? x[17] : undefined, totalRoundTripTime: x[18], roundTripTimeMeasurements: x[19], packetsReceived: Math.max(0, (x[2] ?? 0) - x[15]) });
        });
      }
      for (const x of rows) if (x[0] === 1 && x[2] === t.receiver.ear) {
        const [frames, level, energy, length, width, height, samples, keys] = N.rtcCodec(s.id, false, t.receiver.ear) ?? [], id = `I${T}${kind[0].toUpperCase()}${x[1]}`, c = t.used.hears.find((c) => isMedia(c) && known(c.name)) ?? t.used.hears[0], reports = x[16] > 0, now = performance.now(), e = t.receiver;
        const fps = e.seen && now - e.seen[1] > 50 ? ((frames ?? 0) - e.seen[0]) * 1000 / (now - e.seen[1]) : e.fps ?? 0;
        e.seen = [frames ?? 0, now]; e.fps = fps;
        const near = put('inbound-rtp', id, { ssrc: x[1], kind, mediaType: kind, transportId: T, codecId: codec(c, 'I'), mid: t.mid, trackIdentifier: t.receiver.track.id, remoteId: reports ? `R${id}` : undefined, packetsReceived: x[3], bytesReceived: x[4], headerBytesReceived: x[5], packetsLost: x[6], jitter: c ? x[7] / c.clock : 0, packetsDiscarded: 0, nackCount: x[10], retransmittedPacketsReceived: x[12], retransmittedBytesReceived: x[13], fecPacketsReceived: 0, fecBytesReceived: 0, fecPacketsDiscarded: 0, lastPacketReceivedTimestamp: timestamp,
          jitterBufferDelay: 0, jitterBufferTargetDelay: 0, jitterBufferMinimumDelay: 0, jitterBufferEmittedCount: kind === 'audio' ? samples ?? 0 : frames ?? 0, ...(kind === 'video' ? { framesReceived: x[8], framesDecoded: frames ?? 0, keyFramesDecoded: keys ?? 0, framesRendered: e.source.frames, framesDropped: 0, framesPerSecond: fps, frameWidth: width || undefined, frameHeight: height || undefined, framesAssembledFromMultiplePackets: 0, totalDecodeTime: 0, totalAssemblyTime: 0, totalProcessingDelay: 0, totalInterFrameDelay: 0, totalSquaredInterFrameDelay: 0, freezeCount: 0, totalFreezesDuration: 0, pauseCount: 0, totalPausesDuration: 0, qpSum: 0, firCount: 0, pliCount: x[11], rtxSsrc: undefined, ...(capturing() ? { decoderImplementation: 'rustium', powerEfficientDecoder: false } : {}) }
            : { audioLevel: level ?? 0, totalAudioEnergy: energy ?? 0, totalSamplesDuration: length ?? 0, totalSamplesReceived: samples ?? 0, concealedSamples: 0, silentConcealedSamples: 0, concealmentEvents: 0, insertedSamplesForDeceleration: 0, removedSamplesForAcceleration: 0, totalProcessingDelay: 0, playoutId: put('media-playout', 'AP', { kind: 'audio', synthesizedSamplesDuration: 0, synthesizedSamplesEvents: 0, totalSamplesDuration: length ?? 0, totalPlayoutDelay: 0, totalSamplesCount: samples ?? 0 }) }) });
        if (reports) put('remote-outbound-rtp', `R${id}`, { ssrc: x[1], kind, transportId: T, codecId: codec(c, 'I'), localId: near, packetsSent: x[18], bytesSent: x[19], remoteTimestamp: x[17], reportsSent: x[16], roundTripTimeMeasurements: 0, totalRoundTripTime: 0 });
      }
    }
  }
  if (!s.closed) for (const t of s.transceivers) if (t.sender.track && !t.stopped && !(t.sender.encodings[0].codec && t.sent)) mediaOf(s, t.sender, t.sender.encodings[0], put);
  if (only) {
    // Those of the streams of one track, and whatever they speak of.
    const ids = new Set(), mids = only.t.mid, sender = only === only.t.sender, take = (id) => { const o = r.get(id); if (!o || ids.has(id)) return; ids.add(id); for (const k in o) if (/Id$/.test(k) && k !== 'trackIdentifier') take(o[k]); };
    if (mids !== null) for (const o of r.values()) if (o.mid === mids && o.type === (sender ? 'outbound-rtp' : 'inbound-rtp')) take(o.id);
    for (const id of [...r.keys()]) if (!ids.has(id)) r.delete(id);
  }
  return out.RTCStatsReport({ map: r });
}
Object.assign(out, shapes(`
RTCPeerConnection : EventTarget | new(0 createOffer{ createAnswer{ setLocalDescription{ localDescription currentLocalDescription pendingLocalDescription setRemoteDescription{1 remoteDescription currentRemoteDescription pendingRemoteDescription addIceCandidate{ signalingState iceGatheringState iceConnectionState connectionState canTrickleIceCandidates restartIce( getConfiguration( setConfiguration( close( onnegotiationneeded! onicecandidate! onicecandidateerror! onsignalingstatechange! oniceconnectionstatechange! onicegatheringstatechange! onconnectionstatechange! .generateCertificate{1 getSenders( getReceivers( getTransceivers( addTrack(1 removeTrack(1 addTransceiver(1 ontrack! sctp createDataChannel(1 ondatachannel! getStats{ addStream(1 removeStream(1 getLocalStreams( getRemoteStreams( onaddstream! onremovestream!
RTCRtpSender | transform= track transport .getCapabilities(1 setParameters{1 getParameters( replaceTrack{1 setStreams( getStats{ dtmf createEncodedStreams(
RTCRtpReceiver | transform= track transport .getCapabilities(1 getParameters( getContributingSources( getSynchronizationSources( getStats{ jitterBufferTarget= playoutDelayHint= createEncodedStreams(
RTCRtpTransceiver | mid sender receiver direction= currentDirection stopped stop( setCodecPreferences(1 getHeaderExtensionsToNegotiate( setHeaderExtensionsToNegotiate(1 getNegotiatedHeaderExtensions(
RTCDTMFSender : EventTarget | insertDTMF(1 ontonechange! canInsertDTMF toneBuffer
RTCStatsReport |
`, how));
{
  const { cls, of } = out.RTCStatsReport, copy = (o) => ({ ...o }), P = cls.prototype;
  extend(P, { get size() { return of(this).map.size; } });
  const it = { *entries() { for (const [k, v] of of(this).map) yield [k, copy(v)]; }, *keys() { yield* of(this).map.keys(); }, *values() { for (const v of of(this).map.values()) yield copy(v); } };
  for (const n of ['entries', 'keys', 'values']) extend(P, { [n]: { [n]() { of(this); return Reflect.apply(it[n], this, []); } }[n] });
  extend(P, {
    get(key) { need(arguments, 1, 'get', 'RTCStatsReport'); const v = of(this).map.get(`${key}`); return v && copy(v); },
    has(key) { need(arguments, 1, 'has', 'RTCStatsReport'); return of(this).map.has(`${key}`); },
    forEach(callback, thisArg = undefined) { need(arguments, 1, 'forEach', 'RTCStatsReport'); if (!callable(callback)) throw new TypeError("Failed to execute 'forEach' on 'RTCStatsReport': parameter 1 is not of type 'Function'."); for (const [k, v] of of(this).map) Reflect.apply(callback, thisArg, [copy(v), k, this]); },
  });
  Object.defineProperty(P, Symbol.iterator, { value: P.entries, writable: true, configurable: true });
}

// ---- frames through scripts ----------------------------------------------

/** What is done with the frames of a sender or receiver that a script gives
 * back: the source that it says it is from, its time, what it is, and its bytes. */
function giver(x) {
  const { s, t } = x, sender = x === t.sender;
  return { side: sender ? 'sender' : 'receiver', kind: t.kind,
    put([ssrc, time, type, bytes]) {
      if (s.closed || t.stopped) return;
      if (sender) {
        const e = x.encodings.find((e) => e.ssrc === ssrc) ?? x.encodings[0], [w, h, level] = e.sizes ?? [0, 0, -1];
        if (e.way) act(s, e.way, 'frame', e.ssrc, new Uint8Array(bytes), time, type !== 'delta', w, h, level);
      } else if (x.sizes) act(s, null, 'decode', x.ear, new Uint8Array(bytes), time, type !== 'delta', ...x.sizes);
    },
    wantKey([id, rid]) {
      const l = x.encodings.filter((e) => rid === undefined || e.p.rid === rid && !e.plain);
      if (!l.length) x.through.failed(id, 'NotFoundError');
      for (const e of l) act(s, null, 'key', e.ssrc);
      show(x, true);
    },
    request() { for (const n of x.ssrcs) act(s, t.way, 'wantkey', n); } };
}
/** Has frames go through scripts, or not any more. */
function hold(x, on) {
  const { s, t } = x;
  if (s.closed) return;
  if (x === t.sender) for (const e of x.encodings) { act(s, null, 'hold', e.ssrc, true, on); act(s, null, 'key', e.ssrc); }
  else { act(s, null, 'hold', x.ear, false, on); if (t.kind === 'video' && t.way) for (const n of x.ssrcs) act(s, t.way, 'wantkey', n); }
}
function setTransform(x, v) {
  if (v === undefined) v = null;
  if (v !== null && !through.RTCRtpScriptTransform.is(v)) throw new TypeError("Failed to set the 'transform' property: Failed to convert value to 'RTCRtpScriptTransform'.");
  if (v === x.transform) return v;
  if (x.streams2) throw error('InvalidStateError', 'Encoded streams are in use.');
  const next = v && through.attach(v, giver(x));
  x.through?.drop();
  x.through = next;
  hold(x, !!v);
  return v;
}
function encodedStreams(x) {
  if (x.streams2 || x.transform) throw error('InvalidStateError', "Failed to execute 'createEncodedStreams': Encoded streams were already made.");
  const g = giver(x), e = through.ends(false, (f, bytes) => g.put([f.meta.synchronizationSource, f.meta.rtpTimestamp, f.type, bytes]), () => x.t.kind);
  x.streams2 = true;
  x.through = { frame: (type, meta, data) => e.frame(x.t.kind, type, meta, data), end: e.end };
  hold(x, true);
  return { readable: e.readable, writable: e.writable };
}
if (N.isPage()) expose('RTCPeerConnection', out.RTCPeerConnection.cls, { alias: ['webkitRTCPeerConnection'] });
return out;
})
