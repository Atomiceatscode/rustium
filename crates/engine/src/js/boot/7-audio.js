// ---- Web Audio -----------------------------------------------------------

// Contexts, nodes and parameters: https://webaudio.github.io/web-audio-api/.
// The sound itself is worked out on another thread (`audio.rs`), which knows
// contexts and nodes by numbers.
if (N.isPage()) {
  const { Float32Array, Float64Array, WeakRef, FinalizationRegistry } = global;
  const MOST = 3.4028234663852886e38;
  // What is being done, for errors.
  let doing = null;
  /** Lets a method of a context make a node, whose errors are about it. */
  const by = (method, f) => { const before = doing; doing = `Failed to execute '${method}' on 'BaseAudioContext'`; try { return f(); } finally { doing = before; } };
  const making = (name) => doing ?? `Failed to construct '${name}'`;
  const executing = (method, name) => `Failed to execute '${method}' on '${name}'`, setting = (what, name) => `Failed to set the '${what}' property on '${name}'`;

  const float = (v, how) => { v = Math.fround(+v); if (!isFinite(v)) throw new TypeError(`${how}: The provided float value is non-finite.`); return v; };
  const double = (v, how) => { v = +v; if (!isFinite(v)) throw new TypeError(`${how}: The provided double value is non-finite.`); return v; };
  const floats = (v, how) => new Float32Array(sequence(v).map((x) => float(x, how)));
  const within = (v, low, high, what, how, kind = 'NotSupportedError') => { if (!(v >= low && v <= high)) throw error(kind, `${how}: The ${what} provided (${v}) is outside the range [${low}, ${high}].`); return v; };
  const least = (v, low, what, how) => { if (!(v >= low)) throw new RangeError(`${how}: The ${what} provided (${v}) is less than the minimum bound (${low}).`); return v; };
  const options = (o, type, how) => { if (o === undefined || o === null) return {}; if (typeof o !== 'object' && !callable(o)) throw new TypeError(`${how}: The provided value is not of type '${type}'.`); return o; };
  const member = (o, name, all, type, enumType, how) => {
    const v = o[name];
    if (v === undefined) return undefined;
    if (!all.includes(`${v}`)) throw new TypeError(`${how}: Failed to read the '${name}' property from '${type}': The provided value '${v}' is not a valid enum value of type ${enumType}.`);
    return `${v}`;
  };
  const required = (o, name, type, how) => { const v = o[name]; if (v === undefined) throw new TypeError(`${how}: Failed to read the '${name}' property from '${type}': Required member is undefined.`); return v; };
  const active = () => N.isActive();
  const inactive = (how) => error('InvalidStateError', `${how}: The document is not fully active.`);

  // -- contexts --
  const contexts = new WeakMap(), byId = new Map(), waits = new Map();
  let last = 0;
  const stateOf = (c) => { const s = contexts.get(c); if (!s) throw new TypeError('Illegal invocation'); return s; };
  /** Asks the thread of a context for something that takes time. */
  const later = (s, op, ...args) => { const w = Promise.withResolvers(); waits.set(++last, w); byId.set(s.id, s); N.audio([op, s.id, ...args.map((a) => a === waits ? last : a)]); return w.promise; };
  const change = (s, state) => { if (s.state === state) return; s.state = state; setTimeout(() => N.fire(s.object, 'statechange')); };
  const goneContexts = new FinalizationRegistry((id) => N.audio(['drop', id]));
  const goneNodes = new FinalizationRegistry(([c, id]) => N.audio(['release', c, id]));
  const open = (object, rate, channels, length, queue) => {
    const [id] = N.audio(['open', rate, channels, length, queue]);
    const s = { id, object, rate, channels, length, state: 'suspended', kept: new Map(), registered: new Map(), worklet: null, loaded: false };
    contexts.set(object, s); goneContexts.register(object, id);
    s.destination = new AudioDestinationNode(SECRET, object); s.listener = new AudioListener(SECRET, object);
    return s;
  };
  register('audio', ([id, what, ...r]) => {
    if (what === 'decoded') { const w = waits.get(r[0]); waits.delete(r[0]); w?.resolve(r.slice(1)); return; }
    const s = byId.get(id);
    if (!s) return;
    if (what === 'done' || what === 'paused') {
      const w = waits.get(r[0]); waits.delete(r[0]);
      if (what === 'paused') { s.state = 'suspended'; N.fire(s.object, 'statechange'); }
      w?.resolve();
    } else if (what === 'ended') {
      const n = s.kept.get(r[0]);
      if (n) { s.kept.delete(r[0]); N.fire(n, 'ended'); }
    } else if (what === 'script') {
      const [node, at, ...input] = r, n = s.kept.get(node);
      if (!n) { N.audio(['answer', id, node]); return; }
      const d = nodeState(n), silent = (k) => makeBuffer(s.rate, d.size, Array.from({ length: k }, () => new Float32Array(d.size)));
      const output = d.outputs ? silent(d.outputs) : makeBuffer(s.rate, d.size, []), e = new AudioProcessingEvent('audioprocess', { playbackTime: at, inputBuffer: makeBuffer(s.rate, d.size, input.map((b) => new Float32Array(b))), outputBuffer: output });
      N.fire(n, e);
      N.audio(['answer', id, node, ...buffers.get(output).data.map((c) => c.length === d.size ? c : new Float32Array(d.size))]);
    } else if (what === 'rendered') {
      const [over, ...l] = r, b = makeBuffer(s.rate, l[0].byteLength / 4, l.map((b) => new Float32Array(b)));
      if (over) { s.state = 'closed'; byId.delete(id); }
      s.jobs.shift()?.resolve(b);
      if (over) setTimeout(() => { N.fire(s.object, 'statechange'); N.fire(s.object, new OfflineAudioCompletionEvent('complete', { renderedBuffer: b })); });
    } else if (what === 'registered') {
      const [name, ...l] = r, list = [];
      for (let i = 0; i < l.length; i += 5) list.push(l.slice(i, i + 5));
      s.registered.set(name, list);
    } else if (what === 'module') {
      const [number, failed, value] = r, w = waits.get(number); waits.delete(number);
      if (!failed) s.loaded = true;
      if (failed === 'thrown') { let e; try { [e] = unpack(value); } catch {} w?.reject(e); } else if (failed) w?.reject(failed === 'load' ? error('AbortError', "Unable to load a worklet's module.") : new T[failed](value)); else w?.resolve();
    } else if (what === 'broken') {
      const n = s.kept.get(r[0]);
      if (n) { s.kept.delete(r[0]); N.fire(n, new global.ErrorEvent('processorerror', { message: r[1] ?? '', filename: r[2] ?? '', lineno: r[3] ?? 0, colno: r[4] ?? 0 })); }
    }
  });

  class BaseAudioContext extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    get destination() { return stateOf(this).destination; }
    get sampleRate() { return stateOf(this).rate; }
    get currentTime() { const s = stateOf(this); return N.audio(['time', s.id])[0] ?? 0; }
    get listener() { return stateOf(this).listener; }
    get state() { const s = stateOf(this); return active() ? s.state : 'closed'; }
    get renderQuantumSize() { stateOf(this); return 128; }
    createAnalyser() { return by('createAnalyser', () => new AnalyserNode(this)); }
    createBiquadFilter() { return by('createBiquadFilter', () => new BiquadFilterNode(this)); }
    createBuffer(numberOfChannels, length, sampleRate) { stateOf(this); need(arguments, 3, 'createBuffer', 'BaseAudioContext'); return by('createBuffer', () => new AudioBuffer({ numberOfChannels, length, sampleRate })); }
    createBufferSource() { return by('createBufferSource', () => new AudioBufferSourceNode(this)); }
    createChannelMerger(numberOfInputs = 6) { return by('createChannelMerger', () => new ChannelMergerNode(this, { numberOfInputs })); }
    createChannelSplitter(numberOfOutputs = 6) { return by('createChannelSplitter', () => new ChannelSplitterNode(this, { numberOfOutputs })); }
    createConstantSource() { return by('createConstantSource', () => new ConstantSourceNode(this)); }
    createConvolver() { return by('createConvolver', () => new ConvolverNode(this)); }
    createDelay(maxDelayTime = 1) { return by('createDelay', () => new DelayNode(this, { maxDelayTime })); }
    createDynamicsCompressor() { return by('createDynamicsCompressor', () => new DynamicsCompressorNode(this)); }
    createGain() { return by('createGain', () => new GainNode(this)); }
    createIIRFilter(feedforward, feedback) { need(arguments, 2, 'createIIRFilter', 'BaseAudioContext'); return by('createIIRFilter', () => new IIRFilterNode(this, { feedforward, feedback })); }
    createOscillator() { return by('createOscillator', () => new OscillatorNode(this)); }
    createPanner() { return by('createPanner', () => new PannerNode(this)); }
    createPeriodicWave(real, imag, constraints = {}) {
      need(arguments, 2, 'createPeriodicWave', 'BaseAudioContext');
      return by('createPeriodicWave', () => new PeriodicWave(this, { real, imag, disableNormalization: options(constraints, 'PeriodicWaveConstraints', doing).disableNormalization }));
    }
    createScriptProcessor(bufferSize = 0, numberOfInputChannels = 2, numberOfOutputChannels = 2) {
      stateOf(this);
      return by('createScriptProcessor', () => new ScriptProcessorNode(SECRET, this, bufferSize >>> 0, numberOfInputChannels >>> 0, numberOfOutputChannels >>> 0));
    }
    createStereoPanner() { return by('createStereoPanner', () => new StereoPannerNode(this)); }
    createWaveShaper() { return by('createWaveShaper', () => new WaveShaperNode(this)); }
    async decodeAudioData(audioData, successCallback = undefined, errorCallback = undefined) {
      need(arguments, 1, 'decodeAudioData', 'BaseAudioContext');
      const s = stateOf(this), how = executing('decodeAudioData', 'BaseAudioContext');
      if (N.kind(audioData) !== 'buffer') throw new TypeError(`${how}: parameter 1 is not of type 'ArrayBuffer'.`);
      for (const [i, f] of [successCallback, errorCallback].entries()) if (f !== undefined && f !== null && !callable(f)) throw new TypeError(`${how}: parameter ${i + 2} is not of type 'Function'.`);
      if (!active()) throw inactive(how);
      let e;
      if (audioData.detached) e = error('DataCloneError', `${how}: Cannot decode detached ArrayBuffer`);
      else {
        const w = Promise.withResolvers();
        waits.set(++last, w);
        N.audio(['decode', last, s.rate, audioData.transfer()]);
        const l = await w.promise;
        if (l.length) {
          const b = makeBuffer(s.rate, l[0].byteLength / 4, l.map((c) => new Float32Array(c)));
          if (successCallback) call(successCallback, undefined, b);
          return b;
        }
        e = error('EncodingError', `${how}: Unable to decode audio data`);
      }
      if (errorCallback) call(errorCallback, undefined, e);
      throw e;
    }
  }
  N.handlers(BaseAudioContext.prototype, ['statechange']);
  if (global.isSecureContext) extend(BaseAudioContext.prototype, { get audioWorklet() { const s = stateOf(this); return s.worklet ??= new AudioWorklet(SECRET, s); } });

  class AudioContext extends BaseAudioContext {
    #base; #queue; #sink = ''; #stats = null;
    constructor(contextOptions = {}) {
      super(SECRET);
      const how = "Failed to construct 'AudioContext'";
      if (!active()) throw inactive(how);
      const o = options(contextOptions, 'AudioContextOptions', how);
      let { latencyHint = 'interactive', sampleRate, sinkId } = o;
      if (typeof latencyHint !== 'number' && isNaN(latencyHint)) member({ latencyHint }, 'latencyHint', ['balanced', 'interactive', 'playback'], 'AudioContextOptions', 'AudioContextLatencyCategory', how);
      else latencyHint = double(latencyHint, `${how}: Failed to read the 'latencyHint' property from 'AudioContextOptions'`);
      if (sampleRate !== undefined) sampleRate = within(float(sampleRate, how), 3000, 768000, 'hardware sample rate', how);
      if (sinkId !== undefined && global.isSecureContext) this.#sink = this.#take(sinkId, how);
      const rate = sampleRate ?? 44100;
      this.#base = typeof latencyHint === 'number' ? Math.min(Math.max(latencyHint, 0.01), 0.5) : { interactive: 0.01, balanced: 0.01, playback: 0.02 }[latencyHint];
      this.#queue = this.#base + 0.03;
      const s = open(this, rate, 2, 0, this.#queue);
      byId.set(s.id, s);
      if (this.#sink) N.audio(['mute', s.id, true]);
      if (typeof this.#sink === 'string' && this.#sink !== '') { this.#sink = ''; setTimeout(() => N.fire(this, 'error')); return; }
      later(s, 'run', true, waits).then(() => change(s, 'running'));
    }
    #take(v, how) {
      if (v !== null && typeof v === 'object') { member({ type: required(v, 'type', 'AudioSinkOptions', how) }, 'type', ['none'], 'AudioSinkOptions', 'AudioSinkType', how); return new AudioSinkInfo(SECRET); }
      return `${v}`;
    }
    get baseLatency() { return this.#base; }
    get outputLatency() { return stateOf(this).state === 'running' ? this.#queue : 0; }
    get playbackStats() { return this.#stats ??= new AudioPlaybackStats(SECRET, this); }
    getOutputTimestamp() {
      const s = stateOf(this);
      if (!active() || s.state !== 'running' && !this.currentTime) return { contextTime: 0, performanceTime: 0 };
      return { contextTime: Math.max(0, this.currentTime - this.#queue), performanceTime: N.now() };
    }
    async #to(state, op, on, how) {
      const s = stateOf(this);
      if (!active()) throw inactive(how);
      if (s.state === 'closed' || s.closing) throw error('InvalidStateError', `${how}: Cannot ${op === 'close' ? 'close' : state === 'running' ? 'resume' : 'suspend'} a closed AudioContext.`);
      if (op === 'close') s.closing = true;
      await (op === 'close' ? later(s, 'close', waits) : later(s, 'run', on, waits));
      change(s, state);
      if (op === 'close') byId.delete(s.id);
    }
    async resume() { return this.#to('running', 'run', true, executing('resume', 'AudioContext')); }
    async suspend() { return this.#to('suspended', 'run', false, executing('suspend', 'AudioContext')); }
    async close() { return this.#to('closed', 'close', false, executing('close', 'AudioContext')); }
    createMediaElementSource(mediaElement) { need(arguments, 1, 'createMediaElementSource', 'AudioContext'); return by('createMediaElementSource', () => new MediaElementAudioSourceNode(this, { mediaElement })); }
    createMediaStreamSource(mediaStream) { need(arguments, 1, 'createMediaStreamSource', 'AudioContext'); return by('createMediaStreamSource', () => new MediaStreamAudioSourceNode(this, { mediaStream })); }
    createMediaStreamDestination() { return by('createMediaStreamDestination', () => new MediaStreamAudioDestinationNode(this)); }
    static {
      if (global.isSecureContext) extend(this.prototype, {
        get sinkId() { return this.#sink; },
        async setSinkId(sinkId) {
          const how = executing('setSinkId', 'AudioContext');
          need(arguments, 1, 'setSinkId', 'AudioContext');
          const v = this.#take(sinkId, how), s = stateOf(this), type = (x) => typeof x === 'string' ? x : x.type + '!';
          if (!active()) throw inactive(how);
          if (s.state === 'closed') throw error('InvalidStateError', `${how}: Cannot set the sink of a closed AudioContext.`);
          if (type(v) === type(this.#sink)) return;
          if (typeof v === 'string' && v !== '') throw error('NotFoundError', `${how}: AudioContext.setSinkId(): failed: the device ${v} is not found.`);
          const was = s.state === 'running';
          if (was) { s.state = 'suspended'; N.fire(this, 'statechange'); }
          N.audio(['mute', s.id, typeof v !== 'string']);
          this.#sink = v;
          setTimeout(() => { N.fire(this, 'sinkchange'); if (was) change(s, 'running'); });
        },
      });
    }
  }
  N.handlers(AudioContext.prototype, global.isSecureContext ? ['error', 'sinkchange'] : ['error']);
  class AudioSinkInfo { #type = 'none'; constructor(key = 0) { secret(key); } get type() { return this.#type; } }
  class AudioPlaybackStats {
    #c;
    constructor(key = 0, c) { secret(key); this.#c = c; }
    get underrunDuration() { this.#c; return 0; } get underrunEvents() { this.#c; return 0; } get totalDuration() { return this.#c.currentTime; }
    get averageLatency() { return this.#c.outputLatency; } get minimumLatency() { return this.#c.outputLatency; } get maximumLatency() { return this.#c.outputLatency; }
    resetLatency() { this.#c; }
    toJSON() { const o = {}; for (const k of ['underrunDuration', 'underrunEvents', 'totalDuration', 'averageLatency', 'minimumLatency', 'maximumLatency']) o[k] = this[k]; return o; }
  }

  class OfflineAudioContext extends BaseAudioContext {
    constructor(numberOfChannels, length = undefined, sampleRate = undefined) {
      super(SECRET);
      const how = "Failed to construct 'OfflineAudioContext'";
      if (!arguments.length) throw new TypeError(`${how}: 1 argument required, but only 0 present.`);
      if (arguments.length < 3) {
        const o = arguments[0];
        if (o === null || typeof o !== 'object') throw new TypeError(`${how}: The provided value is not of type 'OfflineAudioContextOptions'.`);
        ({ numberOfChannels = 1 } = o);
        length = o.length ?? null; sampleRate = required(o, 'sampleRate', 'OfflineAudioContextOptions', how);
      }
      numberOfChannels >>>= 0; if (length !== null) length >>>= 0; sampleRate = float(sampleRate, how);
      if (!active()) throw inactive(how);
      within(numberOfChannels, 1, 32, 'number of channels', how);
      if (length === 0) throw error('NotSupportedError', `${how}: The number of frames provided (0) is less than the minimum bound (1).`);
      within(sampleRate, 3000, 768000, 'sampleRate', how);
      const s = open(this, sampleRate, numberOfChannels, length, 0);
      s.offline = true; s.pauses = new Map(); s.jobs = []; s.promised = 0;
    }
    get length() { return stateOf(this).length; }
    async startRendering(chunkSize = null) {
      const s = stateOf(this), how = executing('startRendering', 'OfflineAudioContext');
      if (!active()) throw inactive(how);
      if (chunkSize !== null && chunkSize !== undefined) { chunkSize >>>= 0; if (!chunkSize) throw error('NotSupportedError', `${how}: The chunk size must not be 0.`); } else chunkSize = null;
      if (s.state === 'closed' || s.promised >= (s.length ?? Infinity)) throw error('InvalidStateError', `${how}: cannot call startRendering more than once`);
      s.promised = Math.min(s.length ?? Infinity, chunkSize === null ? s.length ?? s.promised + 128 : s.promised + Math.ceil(chunkSize / 128) * 128);
      const w = Promise.withResolvers();
      s.jobs.push(w); byId.set(s.id, s);
      if (!s.started) { s.started = true; change(s, 'running'); }
      N.audio(['render', s.id, s.promised]);
      return w.promise;
    }
    async suspend(suspendTime) {
      need(arguments, 1, 'suspend', 'OfflineAudioContext');
      const s = stateOf(this), how = executing('suspend', 'OfflineAudioContext'), t = double(suspendTime, how), fail = (m) => { throw error('InvalidStateError', `${how}: ${m}`); };
      if (!active()) throw inactive(how);
      if (s.state === 'closed') fail('the rendering is already finished');
      if (t < 0) fail(`negative suspend time (${t}) is not allowed`);
      if (s.length !== null && t >= s.length / s.rate) fail(`cannot schedule a suspend at ${t} seconds because it is greater than or equal to the total render duration of ${s.length} frames (${s.length / s.rate} seconds)`);
      const f = t * s.rate, near = Math.round(f), frame = Math.ceil((Math.abs(f - near) < 1e-5 ? near : f) / 128) * 128;
      if (s.state === 'running' && frame < Math.round(this.currentTime * s.rate)) fail(`cannot schedule a suspend at frame ${frame} because it is earlier than the current frame`);
      if (s.pauses.has(frame)) fail(`cannot schedule more than one suspend at frame ${frame} (${t} seconds)`);
      const p = later(s, 'pause', frame, waits);
      s.pauses.set(frame, waits.get(last));
      return p;
    }
    async resume() {
      const s = stateOf(this), how = executing('resume', 'OfflineAudioContext');
      if (!active()) throw inactive(how);
      if (s.state === 'closed') throw error('InvalidStateError', `${how}: cannot resume a closed offline context`);
      if (!s.started) throw error('InvalidStateError', `${how}: cannot resume an offline context that has not started`);
      if (s.state === 'running') return;
      change(s, 'running');
      return later(s, 'run', true, waits);
    }
    async close() {
      const s = stateOf(this);
      if (s.state === 'closed') throw error('InvalidStateError', `${executing('close', 'OfflineAudioContext')}: Cannot close a closed context.`);
      change(s, 'closed'); N.audio(['drop', s.id]); byId.delete(s.id);
      for (const w of s.jobs.splice(0)) w.reject(error('AbortError', 'The context was closed.'));
      for (const w of s.pauses.values()) w.reject(error('InvalidStateError', 'The context was closed.'));
    }
  }
  N.handlers(OfflineAudioContext.prototype, ['complete']);
  class OfflineAudioCompletionEvent extends Event {
    #b;
    constructor(type, eventInitDict) {
      const how = "Failed to construct 'OfflineAudioCompletionEvent'";
      if (arguments.length < 2) throw new TypeError(`${how}: 2 arguments required, but only ${arguments.length} present.`);
      super(type, eventInitDict);
      this.#b = required(options(eventInitDict, 'OfflineAudioCompletionEventInit', how), 'renderedBuffer', 'OfflineAudioCompletionEventInit', how);
      if (!buffers.has(this.#b)) throw new TypeError(`${how}: Failed to read the 'renderedBuffer' property from 'OfflineAudioCompletionEventInit': Failed to convert value to 'AudioBuffer'.`);
    }
    get renderedBuffer() { return this.#b; }
  }
  class AudioProcessingEvent extends Event {
    #d;
    constructor(type, eventInitDict) {
      const how = "Failed to construct 'AudioProcessingEvent'";
      if (arguments.length < 2) throw new TypeError(`${how}: 2 arguments required, but only ${arguments.length} present.`);
      super(type, eventInitDict);
      const o = options(eventInitDict, 'AudioProcessingEventInit', how), get = (n) => { const b = required(o, n, 'AudioProcessingEventInit', how); if (!buffers.has(b)) throw new TypeError(`${how}: Failed to read the '${n}' property from 'AudioProcessingEventInit': Failed to convert value to 'AudioBuffer'.`); return b; };
      this.#d = { inputBuffer: get('inputBuffer'), outputBuffer: get('outputBuffer'), playbackTime: double(required(o, 'playbackTime', 'AudioProcessingEventInit', how), how) };
    }
    get playbackTime() { return this.#d.playbackTime; } get inputBuffer() { return this.#d.inputBuffer; } get outputBuffer() { return this.#d.outputBuffer; }
  }

  // -- samples --
  const buffers = new WeakMap(), bufferOf = (b) => { const s = buffers.get(b); if (!s) throw new TypeError('Illegal invocation'); return s; };
  const makeBuffer = (rate, length, data) => { const b = Object.create(AudioBuffer.prototype); buffers.set(b, { rate, length, data }); return b; };
  /** What the thread is to have of a buffer. */
  const contents = (b) => { if (!b) return []; const s = buffers.get(b); return s.data.some((c) => c.length !== s.length) ? [] : [s.rate, ...s.data]; };
  class AudioBuffer {
    constructor(o) {
      const how = making('AudioBuffer');
      if (!arguments.length) throw new TypeError(`${how}: 1 argument required, but only 0 present.`);
      o = options(o, 'AudioBufferOptions', how);
      const length = required(o, 'length', 'AudioBufferOptions', how) >>> 0, n = o.numberOfChannels === undefined ? 1 : o.numberOfChannels >>> 0, rate = float(required(o, 'sampleRate', 'AudioBufferOptions', how), how);
      within(n, 1, 32, 'number of channels', how);
      if (!length) throw error('NotSupportedError', `${how}: The number of frames provided (0) is less than or equal to the minimum bound (0).`);
      within(rate, 3000, 768000, 'sample rate', how);
      let data;
      try { data = Array.from({ length: n }, () => new Float32Array(length)); } catch { throw error('NotSupportedError', `${how}: createBuffer(${n}, ${length}, ${rate}) failed.`); }
      buffers.set(this, { rate, length, data });
    }
    get length() { return bufferOf(this).length; }
    get duration() { const s = bufferOf(this); return s.length / s.rate; }
    get sampleRate() { return bufferOf(this).rate; }
    get numberOfChannels() { return bufferOf(this).data.length; }
    static #channel(b, i, how) { const { data } = bufferOf(b); i >>>= 0; if (i >= data.length) throw error('IndexSizeError', `${executing(how, 'AudioBuffer')}: ${how === 'getChannelData' ? `channel index (${i}) exceeds number of channels (${data.length})` : `The channelNumber provided (${i}) is outside the range [0, ${data.length - 1}].`}`); return data[i]; }
    copyFromChannel(destination, channelNumber, bufferOffset = 0) {
      need(arguments, 2, 'copyFromChannel', 'AudioBuffer');
      if (!(destination instanceof Float32Array)) throw new TypeError("Failed to execute 'copyFromChannel' on 'AudioBuffer': parameter 1 is not of type 'Float32Array'.");
      const c = AudioBuffer.#channel(this, channelNumber, 'copyFromChannel'); bufferOffset >>>= 0;
      if (bufferOffset < c.length) destination.set(c.subarray(bufferOffset, bufferOffset + destination.length));
    }
    copyToChannel(source, channelNumber, bufferOffset = 0) {
      need(arguments, 2, 'copyToChannel', 'AudioBuffer');
      if (!(source instanceof Float32Array)) throw new TypeError("Failed to execute 'copyToChannel' on 'AudioBuffer': parameter 1 is not of type 'Float32Array'.");
      const c = AudioBuffer.#channel(this, channelNumber, 'copyToChannel'); bufferOffset >>>= 0;
      if (bufferOffset < c.length) c.set(source.subarray(0, c.length - bufferOffset), bufferOffset);
    }
    getChannelData(channel) { need(arguments, 1, 'getChannelData', 'AudioBuffer'); return AudioBuffer.#channel(this, channel, 'getChannelData'); }
  }

  // -- parameters --
  const params = new WeakMap(), paramOf = (p) => { const s = params.get(p); if (!s) throw new TypeError('Illegal invocation'); return s; };
  class AudioParam {
    constructor(key = 0, s) { secret(key); params.set(this, s); }
    /** Does something to its plan. */
    static #plan(p, what, method, ...args) {
      const s = paramOf(p);
      if (N.audio(['param', s.c.id, s.id, s.i, what, ...args])[0] === false) throw error('NotSupportedError', `${method === 'value' ? setting('value', 'AudioParam') : executing(method, 'AudioParam')}: ${what} overlaps setValueCurveAtTime(...)`);
      return p;
    }
    static #time(t, how, what = 'Time') { t = +t; if (!isFinite(t)) throw new TypeError(`${how}: The provided double value is non-finite.`); if (t < 0) throw new RangeError(`${how}: ${what} must be a finite non-negative number: ${t}`); return t; }
    get value() { const s = paramOf(this); return N.audio(['value', s.c.id, s.id, s.i])[0] ?? s.usual; }
    set value(v) { paramOf(this); AudioParam.#plan(this, 'value', 'value', float(v, setting('value', 'AudioParam'))); }
    get automationRate() { return paramOf(this).rate; }
    set automationRate(v) {
      const s = paramOf(this); v = `${v}`;
      if (v !== 'a-rate' && v !== 'k-rate') return;
      if (s.fixed && v !== s.rate) throw error('InvalidStateError', `${setting('automationRate', 'AudioParam')}: ${s.fixed}.automationRate is fixed and cannot be changed to "${v}"`);
      s.rate = v; N.audio(['param', s.c.id, s.id, s.i, 'fine', v === 'a-rate']);
    }
    get defaultValue() { return paramOf(this).usual; } get minValue() { return paramOf(this).low; } get maxValue() { return paramOf(this).high; }
    cancelAndHoldAtTime(cancelTime) { need(arguments, 1, 'cancelAndHoldAtTime', 'AudioParam'); return AudioParam.#plan(this, 'hold', 'cancelAndHoldAtTime', AudioParam.#time(cancelTime, executing('cancelAndHoldAtTime', 'AudioParam'))); }
    cancelScheduledValues(cancelTime) { need(arguments, 1, 'cancelScheduledValues', 'AudioParam'); return AudioParam.#plan(this, 'cancel', 'cancelScheduledValues', AudioParam.#time(cancelTime, executing('cancelScheduledValues', 'AudioParam'))); }
    exponentialRampToValueAtTime(value, endTime) {
      need(arguments, 2, 'exponentialRampToValueAtTime', 'AudioParam');
      const how = executing('exponentialRampToValueAtTime', 'AudioParam'), v = float(value, how), t = AudioParam.#time(endTime, how);
      if (v === 0) throw new RangeError(`${how}: The float target value provided (0) should not be in the range (-1.4013e-45, 1.4013e-45).`);
      return AudioParam.#plan(this, 'curve', 'exponentialRampToValueAtTime', v, t);
    }
    linearRampToValueAtTime(value, endTime) { need(arguments, 2, 'linearRampToValueAtTime', 'AudioParam'); const how = executing('linearRampToValueAtTime', 'AudioParam'); return AudioParam.#plan(this, 'line', 'linearRampToValueAtTime', float(value, how), AudioParam.#time(endTime, how)); }
    setTargetAtTime(target, startTime, timeConstant) {
      need(arguments, 3, 'setTargetAtTime', 'AudioParam');
      const how = executing('setTargetAtTime', 'AudioParam');
      return AudioParam.#plan(this, 'near', 'setTargetAtTime', float(target, how), AudioParam.#time(startTime, how), AudioParam.#time(float(timeConstant, how), how, 'Time constant'));
    }
    setValueAtTime(value, startTime) { need(arguments, 2, 'setValueAtTime', 'AudioParam'); const how = executing('setValueAtTime', 'AudioParam'); return AudioParam.#plan(this, 'set', 'setValueAtTime', float(value, how), AudioParam.#time(startTime, how)); }
    setValueCurveAtTime(values, startTime, duration) {
      need(arguments, 3, 'setValueCurveAtTime', 'AudioParam');
      const how = executing('setValueCurveAtTime', 'AudioParam'), l = floats(values, how), t = double(startTime, how), d = double(duration, how);
      if (l.length < 2) throw error('InvalidStateError', `${how}: The curve length provided (${l.length}) is less than the minimum bound (2).`);
      AudioParam.#time(t, how);
      if (d <= 0) throw new RangeError(`${how}: Duration must be a finite positive number: ${d}`);
      return AudioParam.#plan(this, 'list', 'setValueCurveAtTime', l, t, d);
    }
  }
  /** Lists of parameters: name, default, least, most, whether it has a value
   * for each frame, what cannot be changed about that, and its first value. */
  const packParams = (list) => new Float32Array(list.flatMap(([, usual, low, high, fine, , value = usual]) => [usual, low, high, fine ? 1 : 0, value]));
  const makeParams = (c, id, list, holder) => list.map(([, usual, low, high, fine, fixed], i) => new AudioParam(SECRET, { c, id, i, usual: Math.fround(usual), low: Math.fround(low), high: Math.fround(high), rate: fine ? 'a-rate' : 'k-rate', fixed, holder }));
  /** Attributes for the parameters of a node, in their order. */
  const shows = (cls, names) => names.forEach((n, i) => extend(cls.prototype, Object.defineProperty({}, n, { get: { [`get ${n}`]() { const s = nodeStates.get(this); if (!s || !(this instanceof cls)) throw new TypeError('Illegal invocation'); return s.params[i]; } }[`get ${n}`], enumerable: true, configurable: true })));

  // -- nodes --
  const nodeStates = new WeakMap(), nodeState = (n) => { const s = nodeStates.get(n); if (!s) throw new TypeError('Illegal invocation'); return s; };
  const MODES = ['max', 'clamped-max', 'explicit'], MEANINGS = ['speakers', 'discrete'];
  /** What a context must be for a new node. */
  const contextFor = (args, name) => {
    if (!args.length) throw new TypeError(`Failed to construct '${name}': 1 argument required, but only 0 present.`);
    const s = contexts.get(args[0]);
    if (!s) throw new TypeError(`Failed to construct '${name}': parameter 1 is not of type 'BaseAudioContext'.`);
    return s;
  };
  const TWO = { panner: 'Panner', stereo: 'StereoPanner', convolver: 'ConvolverNode', compressor: '' }, FIXED = { merger: 'ChannelMerger', splitter: 'ChannelSplitter' };
  const checkShape = (s, what, v, how) => {
    if (what === 'channelCount') {
      if (s.kind === 'destination') { if (v < 1) within(v, 1, 32, 'channel count', how); if (v > s.most) throw error('IndexSizeError', `${how}: The channel count provided (${v}) is outside the range [1, ${s.most}].`); return; }
      if (FIXED[s.kind]) { if (v !== s.channels) throw error('InvalidStateError', `${how}: ${FIXED[s.kind]}: channelCount cannot be changed from ${s.channels}`); return; }
      if (s.kind === 'script') { if (v !== s.channels) throw error('NotSupportedError', `${how}: channelCount cannot be changed from ${s.channels} to ${v}`); return; }
      if (s.kind in TWO) within(v, 1, 2, 'channelCount', how); else within(v, 1, 32, 'channel count', how).toString();
    } else if (what === 'channelCountMode') {
      if (FIXED[s.kind]) { if (v !== 'explicit') throw error('InvalidStateError', `${how}: ${FIXED[s.kind]}: channelCountMode cannot be changed from 'explicit'`); return; }
      if (s.kind === 'script') { if (v !== 'explicit') throw error('NotSupportedError', `${how}: channelCountMode cannot be changed from 'explicit' to '${v}'`); return; }
      if (s.kind in TWO && v === 'max') throw error('NotSupportedError', `${how}: ${s.kind === 'convolver' ? "ConvolverNode: channelCountMode cannot be changed to 'max'" : s.kind === 'compressor' ? "The provided value 'max' is not an allowed value for ChannelCountMode" : `${TWO[s.kind]}: 'max' is not allowed`}`);
    } else if (s.kind === 'splitter' && v !== 'discrete') throw error('InvalidStateError', `${how}: ChannelSplitter: channelInterpretation cannot be changed from 'discrete'`);
  };
  const tellShape = (s) => N.audio(['shape', s.c.id, s.id, s.channels, MODES.indexOf(s.mode), MEANINGS.indexOf(s.meaning)]);
  /** Fills in what a new object is as a node. */
  const begin = (node, c, kind, { ins = 1, outs = 1, list = [], more = [], channels = 2, mode = 'max', meaning = 'speakers', o = {}, how = '', ...extra }) => {
    const s = { c, kind, ins, outs, out: [], channels, mode, meaning, ...extra };
    const first = [channels, mode, meaning];
    const given = { channelCount: o.channelCount === undefined ? undefined : o.channelCount >>> 0, channelCountMode: member(o, 'channelCountMode', MODES, 'AudioNodeOptions', 'ChannelCountMode', how), channelInterpretation: member(o, 'channelInterpretation', MEANINGS, 'AudioNodeOptions', 'ChannelInterpretation', how) };
    for (const k in given) if (given[k] !== undefined) checkShape(s, k, given[k], how);
    s.channels = given.channelCount ?? channels; s.mode = given.channelCountMode ?? mode; s.meaning = given.channelInterpretation ?? meaning;
    [s.id] = N.audio(['add', c.id, kind, ins, outs, packParams(list), ...more]);
    s.params = makeParams(c, s.id, list, node);
    nodeStates.set(node, s); goneNodes.register(node, [c.id, s.id]);
    if (first[0] !== 2 || s.channels !== 2 || s.mode !== 'max' || s.meaning !== 'speakers') tellShape(s);
    return s;
  };
  const tellNode = (s, ...args) => N.audio(['set', s.c.id, s.id, ...args]);
  class AudioNode extends EventTarget {
    constructor(key = 0) { secret(key); super(); }
    get context() { return nodeState(this).c.object; }
    get numberOfInputs() { return nodeState(this).ins; } get numberOfOutputs() { return nodeState(this).outs; }
    get channelCount() { return nodeState(this).channels; }
    set channelCount(v) { const s = nodeState(this); v >>>= 0; checkShape(s, 'channelCount', v, setting('channelCount', 'AudioNode')); s.channels = v; tellShape(s); }
    get channelCountMode() { return nodeState(this).mode; }
    set channelCountMode(v) { const s = nodeState(this); v = `${v}`; if (!MODES.includes(v)) return; checkShape(s, 'channelCountMode', v, setting('channelCountMode', 'AudioNode')); s.mode = v; tellShape(s); }
    get channelInterpretation() { return nodeState(this).meaning; }
    set channelInterpretation(v) { const s = nodeState(this); v = `${v}`; if (!MEANINGS.includes(v)) return; checkShape(s, 'channelInterpretation', v, setting('channelInterpretation', 'AudioNode')); s.meaning = v; tellShape(s); }
    connect(destination, output = 0, input = 0) {
      need(arguments, 1, 'connect', 'AudioNode');
      const s = nodeState(this), how = executing('connect', 'AudioNode'), p = params.get(destination), t = p ?? nodeStates.get(destination);
      if (!t) throw new TypeError(`${how}: Overload resolution failed.`);
      output >>>= 0; input >>>= 0;
      if (output >= s.outs) throw error('IndexSizeError', `${how}: output index (${output}) exceeds number of outputs (${s.outs}).`);
      if (!p && input >= t.ins) throw error('IndexSizeError', `${how}: input index (${input}) exceeds number of inputs (${t.ins}).`);
      if (t.c !== s.c) throw error('InvalidAccessError', `${how}: cannot connect to an ${p ? 'AudioParam' : 'AudioNode'} belonging to a different audio context.`);
      if (p) input = 0;
      if (!s.out.some((l) => l.output === output && l.to === destination && l.input === input)) {
        s.out.push({ output, to: destination, input, id: t.id, at: p ? p.i : input, param: !!p });
        N.audio(['connect', s.c.id, s.id, output, t.id, p ? p.i : input, !!p]);
      }
      return p ? undefined : destination;
    }
    disconnect(destination = undefined, output = undefined, input = undefined) {
      const s = nodeState(this), how = executing('disconnect', 'AudioNode'), outOf = (o) => { if (o >= s.outs) throw error('IndexSizeError', `${how}: The output index provided (${o}) is outside the range [0, ${s.outs - 1}].`); return o; };
      let test;
      if (arguments.length === 0) test = () => true;
      else if (!(destination !== null && typeof destination === 'object')) {
        if (arguments.length > 1 || destination === null) throw new TypeError(`${how}: Overload resolution failed.`);
        const o = outOf(destination >>> 0); test = (l) => l.output === o;
      } else {
        const p = params.get(destination), t = p ?? nodeStates.get(destination);
        if (!t) throw new TypeError(`${how}: Overload resolution failed.`);
        if (output !== undefined) output = outOf(output >>> 0);
        if (input !== undefined && !p) { input >>>= 0; if (input >= t.ins) throw error('IndexSizeError', `${how}: The input index provided (${input}) is outside the range [0, ${t.ins - 1}].`); }
        test = (l) => l.to === destination && (output === undefined || l.output === output) && (input === undefined || p || l.input === input);
        if (!s.out.some(test)) throw error('InvalidAccessError', output === undefined ? `${how}: the given ${p ? 'AudioParam' : 'destination'} is not connected.` : input === undefined || p ? `${how}: output (${output}) is not connected to the given destination.` : `${how}: output (${output}) is not connected to the input (${input}) of the destination.`);
      }
      s.out = s.out.filter((l) => { if (!test(l)) return true; N.audio(['cut', s.c.id, s.id, l.output, l.id, l.at, l.param]); return false; });
    }
  }
  /** The parts that all constructors of nodes begin with. */
  const start = (args, name) => { const c = contextFor(args, name), how = making(name); return [c, options(args[1], name.replace(/Node$/, '') + 'Options', how), how]; };
  const value = (o, name, usual, how) => o[name] === undefined ? usual : float(o[name], how);

  class AudioDestinationNode extends AudioNode {
    constructor(key = 0, object) {
      secret(key); super(SECRET);
      const c = contexts.get(object);
      nodeStates.set(this, { c, id: 0, kind: 'destination', ins: 1, outs: 1, out: [], params: [], channels: c.channels, mode: 'explicit', meaning: 'speakers', most: Math.max(2, c.channels) });
    }
    get maxChannelCount() { return nodeState(this).most; }
  }
  const EARS = ['positionX', 'positionY', 'positionZ', 'forwardX', 'forwardY', 'forwardZ', 'upX', 'upY', 'upZ'];
  class AudioListener {
    constructor(key = 0, object) { secret(key); nodeStates.set(this, { params: makeParams(contexts.get(object), 1, EARS.map((n, i) => [n, i === 5 ? -1 : i === 7 ? 1 : 0, -MOST, MOST, true]), this) }); }
    setOrientation(x, y, z, xUp, yUp, zUp) { need(arguments, 6, 'setOrientation', 'AudioListener'); const how = executing('setOrientation', 'AudioListener'); [x, y, z, xUp, yUp, zUp].map((v) => float(v, how)).forEach((v, i) => { nodeState(this).params[3 + i].value = v; }); }
    setPosition(x, y, z) { need(arguments, 3, 'setPosition', 'AudioListener'); const how = executing('setPosition', 'AudioListener'); [x, y, z].map((v) => float(v, how)).forEach((v, i) => { nodeState(this).params[i].value = v; }); }
  }
  shows(AudioListener, EARS);

  class GainNode extends AudioNode {
    constructor(context, options = {}) { const [c, o, how] = start(arguments, 'GainNode'); super(SECRET); begin(this, c, 'gain', { o, how, list: [['gain', 1, -MOST, MOST, true, , value(o, 'gain', 1, how)]] }); }
  }
  shows(GainNode, ['gain']);
  class DelayNode extends AudioNode {
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'DelayNode'); super(SECRET);
      const most = o.maxDelayTime === undefined ? 1 : double(o.maxDelayTime, how), first = value(o, 'delayTime', 0, how);
      if (!(most > 0 && most < 180)) throw error('NotSupportedError', `${how}: The max delay time provided (${most}) is outside the range (0, 180).`);
      begin(this, c, 'delay', { o, how, list: [['delayTime', 0, 0, most, true, , first]], more: [most * c.rate] });
    }
  }
  shows(DelayNode, ['delayTime']);
  class StereoPannerNode extends AudioNode {
    constructor(context, options = {}) { const [c, o, how] = start(arguments, 'StereoPannerNode'); super(SECRET); begin(this, c, 'stereo', { o, how, mode: 'clamped-max', list: [['pan', 0, -1, 1, true, , value(o, 'pan', 0, how)]] }); }
  }
  shows(StereoPannerNode, ['pan']);
  class ChannelMergerNode extends AudioNode {
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'ChannelMergerNode'), ins = o.numberOfInputs === undefined ? 6 : o.numberOfInputs >>> 0; super(SECRET);
      within(ins, 1, 32, 'number of inputs', how, 'IndexSizeError');
      begin(this, c, 'merger', { o, how, ins, channels: 1, mode: 'explicit' });
    }
  }
  class ChannelSplitterNode extends AudioNode {
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'ChannelSplitterNode'), outs = o.numberOfOutputs === undefined ? 6 : o.numberOfOutputs >>> 0; super(SECRET);
      within(outs, 1, 32, 'number of outputs', how, 'IndexSizeError');
      begin(this, c, 'splitter', { o, how, outs, channels: outs, mode: 'explicit', meaning: 'discrete' });
    }
  }
  const TUNE = 153600, SHAPES = ['lowpass', 'highpass', 'bandpass', 'lowshelf', 'highshelf', 'peaking', 'notch', 'allpass'];
  const respond = (n, f, gain, phase, name) => {
    const s = nodeState(n), how = executing('getFrequencyResponse', name);
    [f, gain, phase].forEach((a, i) => { if (!(a instanceof Float32Array)) throw new TypeError(`${how}: parameter ${i + 1} is not of type 'Float32Array'.`); });
    for (const [a, what] of [[gain, 'magResponse'], [phase, 'phaseResponse']]) if (a.length !== f.length) throw error('InvalidAccessError', `${how}: The ${what} length provided (${a.length}) is outside the range [${f.length}, ${f.length}].`);
    const [a, b] = N.audio(['respond', s.c.id, s.id, f]);
    gain.set(new Float32Array(a)); phase.set(new Float32Array(b));
  };
  class BiquadFilterNode extends AudioNode {
    #type = 'lowpass';
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'BiquadFilterNode'), type = member(o, 'type', SHAPES, 'BiquadFilterOptions', 'BiquadFilterType', how); super(SECRET);
      begin(this, c, 'biquad', { o, how, list: [['frequency', 350, 0, c.rate / 2, true, , value(o, 'frequency', 350, how)], ['detune', 0, -TUNE, TUNE, true, , value(o, 'detune', 0, how)], ['Q', 1, -MOST, MOST, true, , value(o, 'Q', 1, how)], ['gain', 0, -MOST, 1541.273681640625, true, , value(o, 'gain', 0, how)]] });
      if (type) this.type = type;
    }
    get type() { return this.#type; }
    set type(v) { this.#type; v = `${v}`; if (!SHAPES.includes(v)) return; this.#type = v; tellNode(nodeState(this), 'type', SHAPES.indexOf(v)); }
    getFrequencyResponse(frequencyHz, magResponse, phaseResponse) { need(arguments, 3, 'getFrequencyResponse', 'BiquadFilterNode'); respond(this, frequencyHz, magResponse, phaseResponse, 'BiquadFilterNode'); }
  }
  shows(BiquadFilterNode, ['frequency', 'detune', 'Q', 'gain']);
  class IIRFilterNode extends AudioNode {
    constructor(context, options) {
      if (arguments.length < 2) throw new TypeError(`Failed to construct 'IIRFilterNode': 2 arguments required, but only ${arguments.length} present.`);
      const [c, o, how] = start(arguments, 'IIRFilterNode'), get = (n) => sequence(required(o, n, 'IIRFilterOptions', how)).map((x) => double(x, how)), back = get('feedback'), ahead = get('feedforward');
      super(SECRET);
      within(ahead.length, 1, 20, 'number of feedforward coefficients', how); within(back.length, 1, 20, 'number of feedback coefficients', how);
      if (ahead.every((x) => x === 0)) throw error('InvalidStateError', `${how}: At least one feedforward coefficient must be non-zero.`);
      if (back[0] === 0) throw error('InvalidStateError', `${how}: First feedback coefficient cannot be zero.`);
      begin(this, c, 'iir', { o, how, more: [new Float64Array(ahead), new Float64Array(back)] });
    }
    getFrequencyResponse(frequencyHz, magResponse, phaseResponse) { need(arguments, 3, 'getFrequencyResponse', 'IIRFilterNode'); respond(this, frequencyHz, magResponse, phaseResponse, 'IIRFilterNode'); }
  }
  class DynamicsCompressorNode extends AudioNode {
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'DynamicsCompressorNode'), p = (n, usual, low, high) => [n, usual, low, high, false, `DynamicsCompressor.${n}`, value(o, n, usual, how)]; super(SECRET);
      begin(this, c, 'compressor', { o, how, mode: 'clamped-max', list: [p('threshold', -24, -100, 0), p('knee', 30, 0, 40), p('ratio', 12, 1, 20), p('attack', 0.003, 0, 1), p('release', 0.25, 0, 1)] });
    }
    get reduction() { const s = nodeState(this); return N.audio(['reduction', s.c.id, s.id])[0] ?? 0; }
  }
  shows(DynamicsCompressorNode, ['threshold', 'knee', 'ratio', 'attack', 'release']);
  const takesBuffer = (v, how) => { if (v !== null && v !== undefined && !buffers.has(v)) throw new TypeError(`${how}: Failed to convert value to 'AudioBuffer'.`); return v ?? null; };
  class ConvolverNode extends AudioNode {
    #buffer = null; #normalize = true;
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'ConvolverNode'), b = takesBuffer(o.buffer, how); super(SECRET);
      if (b) ConvolverNode.#fits(c, b, how);
      this.#normalize = !o.disableNormalization;
      begin(this, c, 'convolver', { o, how, mode: 'clamped-max' });
      if (b) this.buffer = b;
    }
    static #fits(c, b, how) {
      const { rate, data } = buffers.get(b);
      if (![1, 2, 4].includes(data.length)) throw error('NotSupportedError', `${how}: The buffer must have 1, 2, or 4 channels, not ${data.length}`);
      if (rate !== c.rate) throw error('NotSupportedError', `${how}: The buffer sample rate of ${rate} does not match the context rate of ${c.rate} Hz.`);
    }
    get buffer() { return this.#buffer; }
    set buffer(v) { const s = nodeState(this), how = setting('buffer', 'ConvolverNode'); v = takesBuffer(v, how); if (v) ConvolverNode.#fits(s.c, v, how); this.#buffer = v; tellNode(s, 'buffer', this.#normalize, ...contents(v)); }
    get normalize() { return this.#normalize; } set normalize(v) { this.#normalize = !!v; }
  }
  const OVERSAMPLE = ['none', '2x', '4x'];
  class WaveShaperNode extends AudioNode {
    #curve = null; #oversample = 'none';
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'WaveShaperNode'), curve = o.curve === undefined ? null : floats(o.curve, how), times = member(o, 'oversample', OVERSAMPLE, 'WaveShaperOptions', 'OverSampleType', how); super(SECRET);
      begin(this, c, 'shaper', { o, how });
      if (curve) this.#take(curve, how);
      if (times) this.oversample = times;
    }
    #take(v, how) {
      if (v && v.length < 2) throw error('InvalidStateError', `${how}: The curve length provided (${v.length}) is less than the minimum bound (2).`);
      this.#curve = v && new Float32Array(v); tellNode(nodeState(this), 'curve', v ?? new Float32Array(0));
    }
    get curve() { return this.#curve && new Float32Array(this.#curve); }
    set curve(v) { const how = setting('curve', 'WaveShaperNode'); if (v !== null && v !== undefined && !(v instanceof Float32Array)) throw new TypeError(`${how}: Failed to convert value to 'Float32Array'.`); this.#take(v ?? null, how); }
    get oversample() { return this.#oversample; }
    set oversample(v) { v = `${v}`; if (!OVERSAMPLE.includes(v)) return; this.#oversample = v; tellNode(nodeState(this), 'times', 1 << OVERSAMPLE.indexOf(v)); }
  }
  class AnalyserNode extends AudioNode {
    #size = 2048; #low = -100; #high = -30; #smoothing = 0.8;
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'AnalyserNode'); super(SECRET);
      const num = (n, usual) => o[n] === undefined ? usual : double(o[n], how), size = o.fftSize === undefined ? 2048 : o.fftSize >>> 0, high = num('maxDecibels', -30), low = num('minDecibels', -100), smoothing = num('smoothingTimeConstant', 0.8);
      AnalyserNode.#sizes(size, how); within(smoothing, 0, 1, 'smoothing value', how, 'IndexSizeError');
      if (low >= high) throw error('IndexSizeError', `${how}: The minDecibels provided (${low}) is greater than or equal to the maxDecibels (${high}).`);
      begin(this, c, 'analyser', { o, how });
      [this.#size, this.#low, this.#high, this.#smoothing] = [size, low, high, smoothing]; this.#tell();
    }
    static #sizes(v, how) { if (v < 32 || v > 32768) within(v, 32, 32768, 'FFT size', how, 'IndexSizeError'); if (v & (v - 1)) throw error('IndexSizeError', `${how}: The value provided (${v}) is not a power of two.`); return v; }
    #tell() { tellNode(nodeState(this), 'analyser', this.#size, this.#low, this.#high, this.#smoothing); }
    get fftSize() { return this.#size; } set fftSize(v) { this.#size; this.#size = AnalyserNode.#sizes(v >>> 0, setting('fftSize', 'AnalyserNode')); this.#tell(); }
    get frequencyBinCount() { return this.#size / 2; }
    get minDecibels() { return this.#low; }
    set minDecibels(v) { const how = setting('minDecibels', 'AnalyserNode'); v = double(v, how); if (v >= this.#high) throw error('IndexSizeError', `${how}: The minDecibels provided (${v}) is greater than the maximum bound (${this.#high}).`); this.#low = v; this.#tell(); }
    get maxDecibels() { return this.#high; }
    set maxDecibels(v) { const how = setting('maxDecibels', 'AnalyserNode'); v = double(v, how); if (v <= this.#low) throw error('IndexSizeError', `${how}: The maxDecibels provided (${v}) is less than the minimum bound (${this.#low}).`); this.#high = v; this.#tell(); }
    get smoothingTimeConstant() { return this.#smoothing; }
    set smoothingTimeConstant(v) { const how = setting('smoothingTimeConstant', 'AnalyserNode'); this.#smoothing = within(double(v, how), 0, 1, 'smoothing value', how, 'IndexSizeError'); this.#tell(); }
    #look(how, what, to, cls) {
      const s = nodeState(this);
      if (!(to instanceof cls)) throw new TypeError(`${executing(how, 'AnalyserNode')}: parameter 1 is not of type '${cls.name}'.`);
      const l = new cls(N.audio(['look', s.c.id, s.id, what])[0]);
      to.set(l.length > to.length ? l.subarray(0, to.length) : l);
    }
    getByteFrequencyData(array) { need(arguments, 1, 'getByteFrequencyData', 'AnalyserNode'); this.#look('getByteFrequencyData', 3, array, Uint8Array); }
    getByteTimeDomainData(array) { need(arguments, 1, 'getByteTimeDomainData', 'AnalyserNode'); this.#look('getByteTimeDomainData', 1, array, Uint8Array); }
    getFloatFrequencyData(array) { need(arguments, 1, 'getFloatFrequencyData', 'AnalyserNode'); this.#look('getFloatFrequencyData', 2, array, Float32Array); }
    getFloatTimeDomainData(array) { need(arguments, 1, 'getFloatTimeDomainData', 'AnalyserNode'); this.#look('getFloatTimeDomainData', 0, array, Float32Array); }
  }
  const FALLOFFS = ['linear', 'inverse', 'exponential'], HEADS = ['equalpower', 'HRTF'], PLACES = ['positionX', 'positionY', 'positionZ', 'orientationX', 'orientationY', 'orientationZ'];
  class PannerNode extends AudioNode {
    #d = { panningModel: 'equalpower', distanceModel: 'inverse', refDistance: 1, maxDistance: 10000, rolloffFactor: 1, coneInnerAngle: 360, coneOuterAngle: 360, coneOuterGain: 0 };
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'PannerNode'); super(SECRET);
      const given = { panningModel: member(o, 'panningModel', HEADS, 'PannerOptions', 'PanningModelType', how), distanceModel: member(o, 'distanceModel', FALLOFFS, 'PannerOptions', 'DistanceModelType', how) };
      for (const n of ['refDistance', 'maxDistance', 'rolloffFactor', 'coneInnerAngle', 'coneOuterAngle', 'coneOuterGain']) if (o[n] !== undefined) given[n] = PannerNode.#check(n, double(o[n], how), how);
      begin(this, c, 'panner', { o, how, mode: 'clamped-max', list: PLACES.map((n, i) => { const usual = i === 3 ? 1 : 0; return [n, usual, -MOST, MOST, true, , value(o, n, usual, how)]; }) });
      for (const k in given) if (given[k] !== undefined) this.#d[k] = given[k];
      this.#tell();
    }
    static #check(n, v, how) {
      if (n === 'maxDistance' && !(v > 0)) throw new RangeError(`${how}: The maxDistance provided (${v}) is less than or equal to the minimum bound (0).`);
      if (n === 'refDistance' || n === 'rolloffFactor') least(v, 0, n, how);
      if (n === 'coneOuterGain') within(v, 0, 1, n, how, 'InvalidStateError');
      return v;
    }
    #tell() { const d = this.#d; tellNode(nodeState(this), 'panner', d.panningModel === 'HRTF', FALLOFFS.indexOf(d.distanceModel), d.refDistance, d.maxDistance, d.rolloffFactor, d.coneInnerAngle, d.coneOuterAngle, d.coneOuterGain); }
    #set(n, v) { const how = setting(n, 'PannerNode'); this.#d[n] = PannerNode.#check(n, double(v, how), how); this.#tell(); }
    get panningModel() { return this.#d.panningModel; } set panningModel(v) { v = `${v}`; if (HEADS.includes(v)) { this.#d.panningModel = v; this.#tell(); } }
    get distanceModel() { return this.#d.distanceModel; } set distanceModel(v) { v = `${v}`; if (FALLOFFS.includes(v)) { this.#d.distanceModel = v; this.#tell(); } }
    get refDistance() { return this.#d.refDistance; } set refDistance(v) { this.#set('refDistance', v); }
    get maxDistance() { return this.#d.maxDistance; } set maxDistance(v) { this.#set('maxDistance', v); }
    get rolloffFactor() { return this.#d.rolloffFactor; } set rolloffFactor(v) { this.#set('rolloffFactor', v); }
    get coneInnerAngle() { return this.#d.coneInnerAngle; } set coneInnerAngle(v) { this.#set('coneInnerAngle', v); }
    get coneOuterAngle() { return this.#d.coneOuterAngle; } set coneOuterAngle(v) { this.#set('coneOuterAngle', v); }
    get coneOuterGain() { return this.#d.coneOuterGain; } set coneOuterGain(v) { this.#set('coneOuterGain', v); }
    setOrientation(x, y, z) { need(arguments, 3, 'setOrientation', 'PannerNode'); const how = executing('setOrientation', 'PannerNode'); [x, y, z].map((v) => float(v, how)).forEach((v, i) => { nodeState(this).params[3 + i].value = v; }); }
    setPosition(x, y, z) { need(arguments, 3, 'setPosition', 'PannerNode'); const how = executing('setPosition', 'PannerNode'); [x, y, z].map((v) => float(v, how)).forEach((v, i) => { nodeState(this).params[i].value = v; }); }
  }
  shows(PannerNode, PLACES);

  // -- sources --
  class AudioScheduledSourceNode extends AudioNode {
    start(when = 0) { launch(this, 'AudioScheduledSourceNode', when); }
    stop(when = 0) {
      const s = nodeState(this), how = executing('stop', 'AudioScheduledSourceNode'); when = double(when, how);
      if (!s.started) throw error('InvalidStateError', `${how}: cannot call stop without calling start first.`);
      least(when, 0, 'stop time', how); N.audio(['stop', s.c.id, s.id, when]);
    }
  }
  N.handlers(AudioScheduledSourceNode.prototype, ['ended']);
  /** Starts a source, which stays until it has ended. */
  const launch = (n, name, when, ...more) => {
    const s = nodeState(n), how = executing('start', name);
    when = double(when, how); more = more.map((x) => x === undefined ? x : double(x, how));
    if (s.started) throw error('InvalidStateError', `${how}: cannot call start more than once.`);
    least(when, 0, 'start time', how); more.forEach((x, i) => { if (x !== undefined) least(x, 0, ['offset', 'duration'][i], how); });
    s.started = true;
    s.c.kept.set(s.id, n);
    N.audio(['start', s.c.id, s.id, when, ...more]);
    s.before?.();
  };
  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(context, options = {}) { const [c, o, how] = start(arguments, 'ConstantSourceNode'); super(SECRET); begin(this, c, 'constant', { o, how, ins: 0, list: [['offset', 1, -MOST, MOST, true, , value(o, 'offset', 1, how)]] }); }
  }
  shows(ConstantSourceNode, ['offset']);
  const TONES = ['sine', 'square', 'sawtooth', 'triangle', 'custom'], waves = new WeakMap();
  class OscillatorNode extends AudioScheduledSourceNode {
    #type = 'sine';
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'OscillatorNode'); super(SECRET);
      const type = member(o, 'type', TONES, 'OscillatorOptions', 'OscillatorType', how), w = o.periodicWave;
      if (w !== undefined && !waves.has(w)) throw new TypeError(`${how}: Failed to read the 'periodicWave' property from 'OscillatorOptions': Failed to convert value to 'PeriodicWave'.`);
      if (type === 'custom' && !w) throw error('InvalidStateError', `${how}: A PeriodicWave must be specified if the type is set to "custom"`);
      const high = c.rate / 2;
      begin(this, c, 'oscillator', { o, how, ins: 0, list: [['frequency', 440, -high, high, true, , value(o, 'frequency', 440, how)], ['detune', 0, -TUNE, TUNE, true, , value(o, 'detune', 0, how)]] });
      if (w) this.setPeriodicWave(w); else if (type) this.type = type;
    }
    get type() { return this.#type; }
    set type(v) {
      v = `${v}`;
      if (v === 'custom') { if (this.#type !== 'custom') throw error('InvalidStateError', `${setting('type', 'OscillatorNode')}: 'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type.`); return; }
      if (!TONES.includes(v)) return;
      this.#type = v; tellNode(nodeState(this), 'type', TONES.indexOf(v));
    }
    setPeriodicWave(periodicWave) {
      need(arguments, 1, 'setPeriodicWave', 'OscillatorNode');
      const w = waves.get(periodicWave);
      if (!w) throw new TypeError("Failed to execute 'setPeriodicWave' on 'OscillatorNode': parameter 1 is not of type 'PeriodicWave'.");
      if (w.c !== nodeState(this).c) throw error('InvalidAccessError', "Failed to execute 'setPeriodicWave' on 'OscillatorNode': the PeriodicWave belongs to a different audio context.");
      this.#type = 'custom'; tellNode(nodeState(this), 'wave', w.real, w.imag, w.normalize);
    }
  }
  shows(OscillatorNode, ['frequency', 'detune']);
  class PeriodicWave {
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'PeriodicWave');
      let imag = o.imag === undefined ? null : floats(o.imag, how), real = o.real === undefined ? null : floats(o.real, how);
      for (const [l, what] of [[real, 'real'], [imag, 'imaginary']]) if (l && l.length < 2) throw error('IndexSizeError', `${how}: The length of the ${what} array provided (${l.length}) is less than the minimum bound (2).`);
      if (real && imag && real.length !== imag.length) throw error('IndexSizeError', `${how}: length of real array (${real.length}) and length of imaginary array (${imag.length}) must match.`);
      if (!real && !imag) { real = new Float32Array(2); imag = new Float32Array([0, 1]); }
      real ??= new Float32Array(imag.length); imag ??= new Float32Array(real.length);
      waves.set(this, { c, real, imag, normalize: !o.disableNormalization });
    }
  }
  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    #buffer = null; #was = false; #loop = false; #from = 0; #to = 0;
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'AudioBufferSourceNode'), b = takesBuffer(o.buffer, how); super(SECRET);
      const from = o.loopStart === undefined ? 0 : double(o.loopStart, how), to = o.loopEnd === undefined ? 0 : double(o.loopEnd, how);
      const s = begin(this, c, 'player', { o: {}, how, ins: 0, list: [['playbackRate', 1, -MOST, MOST, false, 'AudioBufferSource.playbackRate', value(o, 'playbackRate', 1, how)], ['detune', 0, -MOST, MOST, false, 'AudioBufferSource.detune', value(o, 'detune', 0, how)]] });
      // Without anything to play it is over at once.
      s.before = () => {
        if (this.#buffer) this.#acquire();
        else if (!c.offline) setTimeout(() => { if (this.#buffer) return; s.over = true; c.kept.delete(s.id); N.fire(this, 'ended'); });
      };
      if (b) this.buffer = b;
      if (o.loop || from || to) { [this.#loop, this.#from, this.#to] = [!!o.loop, from, to]; this.#tell(); }
    }
    #acquire() { tellNode(nodeState(this), 'buffer', ...contents(this.#buffer)); }
    #tell() { tellNode(nodeState(this), 'loop', this.#loop, this.#from, this.#to); }
    get buffer() { return this.#buffer; }
    set buffer(v) {
      const how = setting('buffer', 'AudioBufferSourceNode'); v = takesBuffer(v, how);
      if (v && this.#was) throw error('InvalidStateError', `${how}: Cannot set buffer to non-null after it has been already been set to a non-null buffer`);
      if (v) this.#was = true;
      this.#buffer = v;
      if (nodeState(this).started && !nodeState(this).over) this.#acquire();
    }
    get loop() { return this.#loop; } set loop(v) { this.#loop = !!v; this.#tell(); }
    get loopStart() { return this.#from; } set loopStart(v) { this.#from = double(v, setting('loopStart', 'AudioBufferSourceNode')); this.#tell(); }
    get loopEnd() { return this.#to; } set loopEnd(v) { this.#to = double(v, setting('loopEnd', 'AudioBufferSourceNode')); this.#tell(); }
    start(when = 0, offset = undefined, duration = undefined) { launch(this, 'AudioBufferSourceNode', when, offset, duration); }
  }
  shows(AudioBufferSourceNode, ['playbackRate', 'detune']);

  class ScriptProcessorNode extends AudioNode {
    constructor(key = 0, object, size, ins, outs) {
      secret(key); super(SECRET);
      const how = doing;
      if (size !== 0 && (size < 256 || size > 16384 || size & (size - 1))) throw error('IndexSizeError', `${how}: buffer size (${size}) must be 0 or a power of two between 256 and 16384.`);
      if (!ins && !outs) throw error('IndexSizeError', `${how}: number of input channels and output channels cannot both be zero.`);
      if (ins > 32) throw error('IndexSizeError', `${how}: number of input channels (${ins}) exceeds maximum (32).`);
      if (outs > 32) throw error('IndexSizeError', `${how}: number of output channels (${outs}) exceeds maximum (32).`);
      size ||= 256;
      const s = begin(this, stateOf(object), 'script', { channels: ins, mode: 'explicit', more: [size, ins, outs], size, outputs: outs });
      s.c.kept.set(s.id, this);
    }
    get bufferSize() { return nodeState(this).size; }
  }
  N.handlers(ScriptProcessorNode.prototype, ['audioprocess']);

  // -- from and to elsewhere --
  const realtime = (object, name, how) => { if (!(object instanceof AudioContext)) throw new TypeError(`${how}: parameter 1 is not of type 'AudioContext'.`); };
  const tappedElements = new WeakSet();
  class MediaElementAudioSourceNode extends AudioNode {
    #element;
    constructor(context, options) {
      if (arguments.length < 2) throw new TypeError(`Failed to construct 'MediaElementAudioSourceNode': 2 arguments required, but only ${arguments.length} present.`);
      const [c, o, how] = start(arguments, 'MediaElementAudioSourceNode'); realtime(context, 'MediaElementAudioSourceNode', how); super(SECRET);
      const e = required(o, 'mediaElement', 'MediaElementAudioSourceOptions', how);
      if (!(e instanceof cls('HTMLMediaElement'))) throw new TypeError(`${how}: Failed to convert value to 'HTMLMediaElement'.`);
      if (tappedElements.has(e)) throw error('InvalidStateError', `${how}: HTMLMediaElement already connected previously to a different MediaElementSourceNode.`);
      tappedElements.add(e); this.#element = e;
      const [tap] = N.audio(['tap']), m = media(e);
      begin(this, c, 'stream', { ins: 0, more: [tap] });
      m.tap = tap; if (m.id) N.audio(['divert', tap, m.id]);
    }
    get mediaElement() { return this.#element; }
  }
  class MediaStreamAudioSourceNode extends AudioNode {
    #stream;
    constructor(context, options) {
      if (arguments.length < 2) throw new TypeError(`Failed to construct 'MediaStreamAudioSourceNode': 2 arguments required, but only ${arguments.length} present.`);
      const [c, o, how] = start(arguments, 'MediaStreamAudioSourceNode'); realtime(context, 'MediaStreamAudioSourceNode', how); super(SECRET);
      const m = required(o, 'mediaStream', 'MediaStreamAudioSourceOptions', how);
      if (!streamLists.has(m)) throw new TypeError(`${how}: Failed to convert value to 'MediaStream'.`);
      const [track] = m.getAudioTracks().sort((a, b) => a.id < b.id ? -1 : 1);
      if (!track) throw error('InvalidStateError', `${how}: MediaStream has no audio track`);
      this.#stream = m; begin(this, c, 'stream', { ins: 0, more: [trackOf(track).source.tap] });
    }
    get mediaStream() { return this.#stream; }
  }
  class MediaStreamAudioDestinationNode extends AudioNode {
    #stream;
    constructor(context, options = {}) {
      const [c, o, how] = start(arguments, 'MediaStreamAudioDestinationNode'); realtime(context, 'MediaStreamAudioDestinationNode', how); super(SECRET);
      const [tap] = N.audio(['tap']);
      begin(this, c, 'record', { o, how, outs: 0, mode: 'explicit', more: [tap] });
      this.#stream = new MediaStream([makeTrack({ kind: 'audio', label: 'MediaStreamAudioDestinationNode', tap, rate: c.sampleRate ?? context.sampleRate })]);
    }
    get stream() { return this.#stream; }
  }

  // -- worklets --
  let portOf;
  class Worklet {
    #s;
    constructor(key = 0, s) { secret(key); this.#s = s; }
    async addModule(moduleURL, o = {}) {
      need(arguments, 1, 'addModule', 'Worklet');
      const how = executing('addModule', 'Worklet'), s = this.#s;
      moduleURL = usv(moduleURL);
      const credentials = member(options(o, 'WorkletOptions', how), 'credentials', ['omit', 'same-origin', 'include'], 'WorkletOptions', 'RequestCredentials', how);
      const p = N.url(moduleURL, N.baseUrl());
      if (!active()) throw inactive(how);
      if (!p) throw error('SyntaxError', `${how}: '${moduleURL}' is not a valid URL.`);
      if (s.add) return s.add(p[HREF], credentials === 'omit');
      if (s.state === 'closed' && !s.offline) throw error('InvalidStateError', `${how}: The context is closed.`);
      return later(s, 'module', waits, p[HREF], credentials === 'omit', portOf(this));
    }
  }
  class AudioWorklet extends Worklet {
    #port; #other;
    constructor(key = 0, s) { super(key, s); const [a, b] = N.ports(); this.#port = new MessagePort(SECRET, a); N.portGive(b); this.#other = b; }
    get port() { return this.#port; }
    static { portOf = (w) => { const p = w.#other; w.#other = 0; return p; }; }
  }
  // Images that scripts draw for styles.
  if (N.isPage() && global.isSecureContext) {
    const waiting = new Map();
    let number = 0, worklet;
    register('paintLoaded', ([, n, failed, message]) => {
      const w = waiting.get(n);
      waiting.delete(n);
      if (failed === false) w.resolve();
      else w.reject(failed === 'load' ? new DOMException("The user aborted a request.", 'AbortError') : new SyntaxError(message));
    });
    const add = (url, omits) => { const w = Promise.withResolvers(); waiting.set(++number, w); N.paintModule(number, url, omits); return w.promise; };
    extend(global.CSS, { get paintWorklet() { return worklet ??= new Worklet(SECRET, { add }); } });
  }
  const maps = new WeakMap(), mapOf = (m) => { const l = maps.get(m); if (!l) throw new TypeError('Illegal invocation'); return l; };
  class AudioParamMap {
    constructor(key = 0, list) { secret(key); maps.set(this, list); }
    get size() { return mapOf(this).length; }
    get(key) { need(arguments, 1, 'get', 'AudioParamMap'); return mapOf(this).find((p) => p[0] === `${key}`)?.[1]; }
    has(key) { need(arguments, 1, 'has', 'AudioParamMap'); return mapOf(this).some((p) => p[0] === `${key}`); }
  }
  pairs(AudioParamMap, 'AudioParamMap', mapOf);
  class AudioWorkletNode extends AudioNode {
    #params; #port;
    constructor(context, name, nodeOptions = {}) {
      const how = "Failed to construct 'AudioWorkletNode'";
      if (arguments.length < 2) throw new TypeError(`${how}: 2 arguments required, but only ${arguments.length} present.`);
      const c = contextFor(arguments, 'AudioWorkletNode'), o = options(nodeOptions, 'AudioWorkletNodeOptions', how); super(SECRET);
      name = `${name}`;
      const ins = o.numberOfInputs === undefined ? 1 : o.numberOfInputs >>> 0, outs = o.numberOfOutputs === undefined ? 1 : o.numberOfOutputs >>> 0;
      const counts = o.outputChannelCount === undefined ? null : sequence(o.outputChannelCount).map((n) => n >>> 0), given = o.parameterData === undefined ? {} : options(o.parameterData, 'record', how), own = o.processorOptions;
      const data = {}; for (const k of Reflect.ownKeys(given)) if (typeof k === 'string' && Object.getOwnPropertyDescriptor(given, k)?.enumerable) data[k] = double(given[k], how);
      if (own !== undefined && own !== null && typeof own !== 'object' && !callable(own)) throw new TypeError(`${how}: Failed to read the 'processorOptions' property from 'AudioWorkletNodeOptions': The provided value is not of type 'object'.`);
      if (!c.registered.has(name)) throw error('InvalidStateError', c.loaded ? `${how}: AudioWorkletNode cannot be created: The node name '${name}' is not defined in AudioWorkletGlobalScope.` : `${how}: AudioWorkletNode cannot be created: AudioWorklet does not have a valid AudioWorkletGlobalScope. Load a script via audioWorklet.addModule() first.`);
      if (!ins && !outs) throw error('NotSupportedError', `${how}: AudioWorkletNode cannot be created: Number of inputs and number of outputs cannot be both zero.`);
      if (counts) {
        for (const n of counts) if (n < 1 || n > 32) throw error('NotSupportedError', `${how}: AudioWorkletNode cannot be created: Channel count (${n}) must be in the range [1, 32].`);
        if (counts.length !== outs) throw error('IndexSizeError', `${how}: AudioWorkletNode cannot be created: Length of specified 'outputChannelCount' (${counts.length}) does not match the given number of outputs (${outs}).`);
      }
      const passed = { numberOfInputs: ins, numberOfOutputs: outs };
      if (o.parameterData !== undefined) passed.parameterData = data;
      if (own !== undefined) passed.processorOptions = own;
      if (counts) passed.outputChannelCount = counts;
      for (const k of ['channelCount', 'channelCountMode', 'channelInterpretation']) if (o[k] !== undefined) passed[k] = k === 'channelCount' ? o[k] >>> 0 : `${o[k]}`;
      const list = c.registered.get(name), all = pack(passed, [], how.replace('Failed to construct ', ''));
      const s = begin(this, c, 'worklet', { o, how, ins, outs, list: list.map(([n, usual, low, high, fine]) => [n, usual, low, high, fine, , has(data, n) ? Math.fround(data[n]) : usual]), more: [new Float32Array(counts ?? (ins === 1 && outs === 1 ? [] : Array(outs).fill(1)))] });
      this.#params = new AudioParamMap(SECRET, list.map((p, i) => [p[0], s.params[i]]));
      const [a, b] = N.ports(); this.#port = new MessagePort(SECRET, a); N.portGive(b);
      c.kept.set(s.id, this); byId.set(c.id, c);
      N.audio(['make', c.id, s.id, name, b, ...all]);
    }
    get parameters() { return this.#params; }
    get port() { return this.#port; }
  }
  N.handlers(AudioWorkletNode.prototype, ['processorerror']);

  Object.entries({ BaseAudioContext, AudioContext, OfflineAudioContext, OfflineAudioCompletionEvent, AudioProcessingEvent, AudioBuffer, AudioParam, AudioNode, AudioDestinationNode, AudioListener, GainNode, DelayNode, StereoPannerNode, ChannelMergerNode, ChannelSplitterNode,
    BiquadFilterNode, IIRFilterNode, DynamicsCompressorNode, ConvolverNode, WaveShaperNode, AnalyserNode, PannerNode, AudioScheduledSourceNode, ConstantSourceNode, OscillatorNode, PeriodicWave, AudioBufferSourceNode, ScriptProcessorNode,
    MediaElementAudioSourceNode, MediaStreamAudioSourceNode, MediaStreamAudioDestinationNode, AudioWorkletNode, AudioParamMap, AudioSinkInfo }).forEach(([n, c]) => expose(n, c));
  for (const [n, c] of Object.entries({ Worklet, AudioWorklet, AudioPlaybackStats })) expose(n, c, { hidden: !global.isSecureContext });
}

// ---- the inside of an audio worklet --------------------------------------

/** What the global object of a worklet has besides the language. */
const IN_WORKLETS = `AbortController AbortSignal AggregateError Array ArrayBuffer AsyncDisposableStack Atomics BigInt BigInt64Array BigUint64Array Boolean
ByteLengthQueuingStrategy CountQueuingStrategy CustomEvent DOMException DataView Date DisposableStack Error ErrorEvent EvalError Event EventTarget FinalizationRegistry Float16Array Float32Array
Float64Array Function Infinity Int16Array Int32Array Int8Array Intl Iterator JSON Map Math MessageEvent MessagePort NaN Number Object Promise PromiseRejectionEvent
Proxy QuotaExceededError RangeError ReadableByteStreamController ReadableStream ReadableStreamBYOBReader ReadableStreamBYOBRequest ReadableStreamDefaultController ReadableStreamDefaultReader
ReferenceError Reflect RegExp Set String SuppressedError Symbol SyntaxError Temporal TextDecoder TextEncoder TransformStream TransformStreamDefaultController TypeError URIError
URL URLSearchParams Uint16Array Uint32Array Uint8Array Uint8ClampedArray WeakMap WeakRef WeakSet WebAssembly WritableStream WritableStreamDefaultController WritableStreamDefaultWriter
console decodeURI decodeURIComponent encodeURI encodeURIComponent escape eval globalThis isFinite isNaN parseFloat parseInt undefined unescape`.split(/\s+/);

register('workletScope', (sampleRate, portId) => {
  const { Float32Array } = global, processors = new Map(), nodes = new Map();
  let frame = -1, pending = null;
  N.portTake(portId);
  const port = new MessagePort(SECRET, portId), now = () => frame < 0 ? N.audio(['now'])[0] : frame;
  class WorkletGlobalScope extends EventTarget { constructor(key = 0) { secret(key); super(); } }
  class AudioWorkletGlobalScope extends WorkletGlobalScope {}
  class AudioWorkletProcessor {
    #port;
    constructor() { if (!pending) throw new TypeError('Illegal invocation'); this.#port = pending.port; pending = null; }
    get port() { return this.#port; }
  }
  N.reduce(IN_WORKLETS, AudioWorkletGlobalScope.prototype);
  expose('WorkletGlobalScope', WorkletGlobalScope); expose('AudioWorkletGlobalScope', AudioWorkletGlobalScope); expose('AudioWorkletProcessor', AudioWorkletProcessor);
  const how = "Failed to execute 'registerProcessor' on 'AudioWorkletGlobalScope'", MOST = 3.4028234663852886e38;
  const isConstructor = (f) => { try { Reflect.construct(Object, [], f); return callable(f); } catch { return false; } };
  const float = (v) => { v = Math.fround(+v); if (!isFinite(v)) throw new TypeError(`${how}: The provided float value is non-finite.`); return v; };
  extend(global, {
    get currentFrame() { return now(); }, get currentTime() { return now() / sampleRate; }, get sampleRate() { return sampleRate; }, get port() { return port; },
    registerProcessor(name, processorCtor) {
      need(arguments, 2, 'registerProcessor', 'AudioWorkletGlobalScope');
      name = `${name}`;
      if (!callable(processorCtor)) throw new TypeError(`${how}: parameter 2 is not of type 'Function'.`);
      if (name === '') throw error('NotSupportedError', `${how}: The processor name cannot be empty.`);
      if (processors.has(name)) throw error('NotSupportedError', `${how}: An AudioWorkletProcessor with name:"${name}" is already registered.`);
      if (!isConstructor(processorCtor)) throw new TypeError(`${how}: The provided class definition of "${name}" AudioWorkletProcessor is invalid.`);
      const proto = processorCtor.prototype;
      if (proto === null || typeof proto !== 'object' && !callable(proto)) throw new TypeError(`${how}: The 'prototype' property of the constructor "${name}" is not an object.`);
      const all = [], given = processorCtor.parameterDescriptors;
      if (given !== undefined) for (const d of sequence(given)) {
        const o = d ?? {};
        if (typeof o !== 'object' && !callable(o)) throw new TypeError(`${how}: The provided value is not of type 'AudioParamDescriptor'.`);
        const { automationRate = 'a-rate', defaultValue = 0, maxValue = MOST, minValue = -MOST } = o;
        if (!['a-rate', 'k-rate'].includes(`${automationRate}`)) throw new TypeError(`${how}: The provided value '${automationRate}' is not a valid enum value of type AutomationRate.`);
        if (o.name === undefined) throw new TypeError(`${how}: Failed to read the 'name' property from 'AudioParamDescriptor': Required member is undefined.`);
        const one = [`${o.name}`, float(defaultValue), float(minValue), float(maxValue), `${automationRate}` === 'a-rate'];
        if (all.some((p) => p[0] === one[0])) throw error('NotSupportedError', `${how}: Found a duplicate name "${one[0]}" in parameterDescriptors() from the AudioWorkletProcessor definition of "${name}".`);
        if (!(one[1] >= one[2] && one[1] <= one[3])) throw error('InvalidStateError', `${how}: The defaultValue provided (${one[1]}) is outside the range [${one[2]}, ${one[3]}].`);
        all.push(one);
      }
      processors.set(name, { ctor: processorCtor, params: all });
      N.audio(['tell', 'registered', name, ...all.flat()]);
    },
  });
  register('workletAdd', (number, url) => {
    N.importModule(url).then(() => N.audio(['tell', 'module', number, false]), (e) => {
      const failed = e instanceof TypeError && /^Failed to fetch/.test(e.message);
      if (failed) { N.audio(['tell', 'module', number, 'load']); return; }
      // Errors of a script that runs concern nobody else.
      if (!(e instanceof SyntaxError)) { N.report(e); N.audio(['tell', 'module', number, false]); return; }
      N.audio(['tell', 'module', number, 'SyntaxError', e.message]);
    });
  });
  register('workletMake', (node, [name], list, id) => {
    N.portTake(id);
    const p = processors.get(name), port = new MessagePort(SECRET, id);
    const fail = (e) => { N.report(e); N.audio(['tell', 'broken', node, ...N.errorInfo(e)]); };
    try {
      const [options] = unpack(list);
      pending = { port };
      const o = new p.ctor(options);
      pending = null;
      nodes.set(node, { o, params: p.params, spent: false });
    } catch (e) { pending = null; fail(e); nodes.set(node, null); }
  });
  register('workletRun', (node, now, sizes, data) => {
    frame = now;
    const n = nodes.get(node);
    if (n === undefined) return undefined;
    if (n === null) return null;
    let at = 0, k = 1;
    const freeze = Object.freeze, take = (size) => { const l = new Float32Array(data.slice(at, at + size * 4)); at += size * 4; return l; };
    const inputs = [], outputs = [], all = [true], params = {};
    for (let i = sizes[0]; i > 0; i--) { const l = []; for (let c = sizes[k++]; c > 0; c--) l.push(take(128)); inputs.push(freeze(l)); }
    for (let i = sizes[k++]; i > 0; i--) { const l = []; for (let c = sizes[k++]; c > 0; c--) { const a = new Float32Array(128); l.push(a); all.push(a); } outputs.push(freeze(l)); }
    for (const [name] of n.params) params[name] = take(sizes[k++]);
    try {
      const f = n.o.process;
      if (!callable(f)) throw new TypeError("The 'process' property of an AudioWorkletProcessor is not a function.");
      all[0] = !!Reflect.apply(f, n.o, [freeze(inputs), freeze(outputs), params]);
      return all;
    } catch (e) {
      nodes.set(node, null);
      N.report(e); N.audio(['tell', 'broken', node, ...N.errorInfo(e)]);
      return null;
    } finally { frame = -1; }
  });
});

// ---- the inside of a paint worklet ---------------------------------------

register('paintScope', (ratio) => {
  const painters = new Map(), { OffscreenCanvasRenderingContext2D: Usual } = global, broken = new Set();
  class WorkletGlobalScope { constructor(key = 0) { secret(key); } }
  class PaintWorkletGlobalScope extends WorkletGlobalScope {}
  class PaintSize { #w; #h; constructor(key = 0, w, h) { secret(key); this.#w = w; this.#h = h; } get width() { return this.#w; } get height() { return this.#h; } }
  class PaintRenderingContext2D { constructor(key = 0) { secret(key); } }
  const own = PaintRenderingContext2D.prototype, usual = Usual.prototype, scales = new WeakMap();
  const NOT = /^(constructor|canvas|getImageData|putImageData|createImageData|measureText|fillText|strokeText|font.*|text.*|direction|letterSpacing|wordSpacing|lang|getContextAttributes|drawFocusIfNeeded|commit|isContextLost)$/;
  for (const k of Reflect.ownKeys(usual)) if (typeof k !== 'string' || !NOT.test(k)) { const d = Object.getOwnPropertyDescriptor(usual, k); if (typeof k === 'string') Object.defineProperty(own, k, d); }
  // Places are in pixels of the style, of which the screen can have more.
  const { setTransform, transform, reset, getTransform, drawImage, createPattern } = usual;
  const base = (c) => { const k = scales.get(c); Reflect.apply(setTransform, c, [k, 0, 0, k, 0, 0]); };
  const drawable = (i) => {
    if (typedState.get(i)?.op !== 'image') return i;
    const t = cssTokens(typedState.get(i).text)?.[0], url = t?.t === 'url' ? t.raw.slice(4, -1).trim() : t?.items?.map((x) => x.raw).join('').trim().slice(1, -1);
    const b = url && N.pageImage(url);
    if (!b) throw error('InvalidStateError', 'The image is not loaded.');
    return b;
  };
  extend(own, {
    setTransform(...a) {
      base(this);
      if (a.length === 0) return;
      if (a.length < 6) { const m = DOMMatrixReadOnly.fromMatrix(a[0]); a = [m.a, m.b, m.c, m.d, m.e, m.f]; }
      Reflect.apply(transform, this, a);
    },
    resetTransform() { base(this); },
    getTransform() { const k = 1 / scales.get(this); return new DOMMatrix([k, 0, 0, k, 0, 0]).multiply(Reflect.apply(getTransform, this, [])); },
    reset() { Reflect.apply(reset, this, []); base(this); },
    drawImage(image, ...a) { return Reflect.apply(drawImage, this, [drawable(image), ...a]); },
    createPattern(image, repetition) { return Reflect.apply(createPattern, this, [drawable(image), repetition]); },
  });
  N.reduce([...IN_WORKLETS, 'Path2D', 'CanvasGradient', 'CanvasPattern', 'ImageBitmap', 'DOMMatrix', 'DOMMatrixReadOnly', 'DOMPoint', 'DOMPointReadOnly', 'StylePropertyMapReadOnly', ...Object.getOwnPropertyNames(global).filter((n) => /^CSS[A-Z]\w*(Value|Array|Component)$|^CSS(Translate|Rotate|Scale|Skew|SkewX|SkewY|Perspective|Math\w+)$/.test(n))], PaintWorkletGlobalScope.prototype);
  expose('WorkletGlobalScope', WorkletGlobalScope); expose('PaintWorkletGlobalScope', PaintWorkletGlobalScope); expose('PaintRenderingContext2D', PaintRenderingContext2D); expose('PaintSize', PaintSize);
  const how = "Failed to execute 'registerPaint' on 'PaintWorkletGlobalScope'";
  const isConstructor = (f) => { try { Reflect.construct(Object, [], f); return callable(f); } catch { return false; } };
  const names = (v) => v === undefined ? [] : sequence(v).map(String);
  extend(global, {
    get devicePixelRatio() { return ratio; },
    registerPaint(name, paintCtor) {
      need(arguments, 2, 'registerPaint', 'PaintWorkletGlobalScope');
      name = `${name}`;
      if (name === '') throw new TypeError(`${how}: The empty string is not a valid name.`);
      if (!callable(paintCtor)) throw new TypeError(`${how}: parameter 2 is not of type 'Function'.`);
      if (painters.has(name)) throw error('InvalidModificationError', `${how}: A class with name:'${name}' is already registered.`);
      const read = () => {
        const known = (n) => n.startsWith('--') ? n.length > 2 : N.supports(n, 'initial');
        const props = names(paintCtor.inputProperties).map((n) => n.startsWith('--') ? n : n.toLowerCase()).filter(known), args = names(paintCtor.inputArguments);
        for (const a of args) if (!N.isSyntax(a)) throw new TypeError(`${how}: Invalid argument types.`);
        return [props, args];
      };
      const [props, args] = read(), options = paintCtor.contextOptions;
      if (options !== undefined && options !== null && typeof options !== 'object' && !callable(options)) throw new TypeError(`${how}: The provided value is not of type 'PaintRenderingContext2DSettings'.`);
      const alpha = options?.alpha === undefined ? true : !!options.alpha;
      if (!isConstructor(paintCtor)) throw new TypeError(`${how}: The 'paintCtor' object is not a constructor.`);
      const proto = paintCtor.prototype;
      if (proto === null || typeof proto !== 'object' && !callable(proto)) throw new TypeError(`${how}: The 'prototype' object on the class is not an object.`);
      const paint = proto.paint;
      if (!callable(paint)) throw new TypeError(`${how}: The 'paint' property on the prototype is not a function.`);
      const p = { ctor: paintCtor, paint, props, args, alpha, o: null, bad: false };
      painters.set(name, p);
      // More than one world may get the script; they all have to agree.
      try { p.bad = JSON.stringify(read()) !== JSON.stringify([props, args]); } catch { p.bad = true; }
      N.paintTell(['painter', name, ...props]);
    },
  });
  register('paintAdd', (number, url) => {
    N.importModule(url).then(() => N.paintTell(['module', number, false]), (e) => {
      if (e instanceof TypeError && /^Failed to fetch/.test(e.message)) { N.paintTell(['module', number, 'load']); return; }
      if (!(e instanceof SyntaxError)) { N.report(e); N.paintTell(['module', number, false]); return; }
      N.paintTell(['module', number, 'SyntaxError', e.message]);
    });
  });
  const LIKE = { image: 'background-image', number: 'width', transform: 'transform' };
  const valuesOf = (name, [kind, ...l]) => l.map((t) => kind === 'ident' ? new CSSKeywordValue(solid(cssTokens(t))[0].name) : kind === 'any' ? readUnparsed(cssTokens(t)) : LIKE[kind] ? readStyleValue(LIKE[kind], t) : opaqueValue(name, t));
  register('paintRun', (name, w, h, scale, given, values) => {
    const p = painters.get(name);
    if (!p || p.bad) return null;
    // Arguments that nobody asked for do no harm; those that are missing do.
    const args = [];
    if (given.length < p.args.length) return null;
    for (let i = 0; i < p.args.length; i++) {
      const v = N.paintArgument(p.args[i], given[i]);
      if (!v) return null;
      args.push(...valuesOf('', v));
    }
    if (p.o === null) try { p.o = new p.ctor(); } catch (e) { p.bad = true; throw e; }
    const all = new Map(values.map((v) => [v[0], v]));
    const map = new StylePropertyMapReadOnly(SECRET, { text: (n) => all.has(n) ? all.get(n)[1] || ' ' : '', names: () => [...all.keys()], items: (n) => { const v = all.get(n); return v.length > 2 ? valuesOf(n, v.slice(2)) : n.startsWith('--') ? [readUnparsed(cssTokens(v[1]))] : null; } });
    const c = N.context2d(null, !p.alpha, Math.max(1, Math.min(8192, Math.round(w * scale))), Math.max(1, Math.min(8192, Math.round(h * scale))));
    Object.setPrototypeOf(c, own);
    scales.set(c, scale);
    base(c);
    Reflect.apply(p.paint, p.o, [c, new PaintSize(SECRET, w, h), map, args]);
    return c;
  });
});

// ---- parts that run when they are needed ---------------------------------

const partsRun = [], shared = { Object, Reflect, Map, WeakMap, TypeError, Promise, Event, setTimeout, secret, SECRET, expose, exposeStrict, extend, error, need, dictionary, call, isView: ArrayBuffer.isView,
  targetRanges, File, fileAt, setFiles: (e, l) => setFiles(e, newFileList(l)), copies, blobBytes, encodeText, viewBytes, inBucket, WritableStream: global.WritableStream, filesPart: () => filesPart(), windowOnly: (t) => windowOnly(t ?? global),
  newFactory: (b) => newFactory(b), newCaches: (b) => newCaches(b),
  Blob, EventTarget, Set, clearTimeout, timing: { PerformanceEntry }, timedCall, streamLists, trackOf, watchTrack, watchStream, captureSinks,
  Date, Number, String, Array, Math, RegExp, AbortSignal, AbortController, JSON, WeakSet, RangeError, SyntaxError, DOMException, Symbol, Uint8Array, BigInt, queueMicrotask, pairs, single, constants, navigator, clipboard: CLIPBOARD, newId, clone,
  isElement: (o, name) => o instanceof cls(name), baseURL: () => N.isPage() ? global.document.baseURI : pageParts()[0], atob, btoa, get DOMParser() { return cls('DOMParser'); }, isMedia: N.isPage() && isMedia,
  abortSignal, signalState, setSignal, sequence, usv, URL, origin, pageParts, isPage: N.isPage(), consent, askFor, permissionsSeen,
  canvasOf, contextOf, isTaken: (c) => taken.has(c) || goneCanvases.has(c), offscreen, OffscreenCanvas, ImageData, imageBytes: plainBytes, ImageBitmap: global.ImageBitmap,
  // Everything after the parts before `makers.js` needs is here.
  agents, nearby, makers: () => lazily(10), classes: (n) => ({ EventTarget, Event, DOMException, PerformanceEntry })[n] ?? (n === 'Screen' ? Screen : global[n]), DataView, ArrayBuffer, Float32Array, Float64Array, parseInt, Intl: global.Intl, isA, HREF, ORIGIN, PROTOCOL, HOSTNAME,
  ReadableStream: global.ReadableStream, streams, socketAddress, Request: global.Request, requestState, bodies, headerList, errand, newHeaders, Headers: global.Headers, load, QuotaExceededError: global.QuotaExceededError, uuid, screenStates, DOMRect: global.DOMRect, DOMPointReadOnly: global.DOMPointReadOnly, Element: global.Element,
  DOMRectReadOnly: global.DOMRectReadOnly, moves, frames, canvasAlpha: (c) => !contextOf.get(c)?.opaque, performance, setInterval, clearInterval, makeTrack, isCapturing, tellFrame: newFrame, endTrack, muteTrack, newMediaStream: nameStream, putTrack: addTo, dropTrack: takeFrom, pack, unpack, transfers, portTalk, workerPort, through: () => throughPart() };
function lazily(i) { return partsRun[i] ??= N.part(i)(N, global, shared); }
register('part', lazily);
const isNavigator = (o) => { if (o !== navigator) throw new TypeError('Illegal invocation'); };
const platformPart = () => lazily(2), devicePart = () => lazily(3), notePart = () => lazily(4), vitalsPart = () => lazily(6), filesPart = () => lazily(7), portsPart = () => lazily(11), wirePart = () => lazily(12), offersPart = () => lazily(13), codecsPart = () => lazily(14), floatPart = () => lazily(15), keysPart = () => lazily(16), callsPart = () => lazily(17), throughPart = () => lazily(18), gpuPart = () => lazily(19), carryPart = () => lazily(20);
register('pickFor', (e) => { filesPart().pickFor(e).catch((e) => reportError(e)); });
if (global.isSecureContext) {
  extend(Navigator.prototype, { get gpu() { isNavigator(this); return gpuPart().gpu; } });
  extend(Navigator.prototype, { get storageBuckets() { isNavigator(this); return filesPart().buckets; } });
  if (N.isPage()) extend(global, {
    showDirectoryPicker(options = undefined) { return filesPart().showDirectoryPicker(this, options); },
    showOpenFilePicker(options = undefined) { return filesPart().showOpenFilePicker(this, options); },
    showSaveFilePicker(options = undefined) { return filesPart().showSaveFilePicker(this, options); },
  });
  extend(Navigator.prototype, { get locks() { isNavigator(this); return platformPart().locks; }, get storage() { isNavigator(this); return platformPart().storage; }, get webkitTemporaryStorage() { isNavigator(this); return platformPart().quota; }, get webkitPersistentStorage() { isNavigator(this); return platformPart().quota; }, get userAgentData() { isNavigator(this); return platformPart().userAgentData; } });
  if (N.isPage() || N.serviceSelf()[0] === null) extend(Navigator.prototype, { get usb() { isNavigator(this); return portsPart().usb; }, get serial() { isNavigator(this); return portsPart().serial; } });
  if (N.isPage() || N.serviceSelf()[0] !== null) extend(Navigator.prototype, { get hid() { isNavigator(this); return portsPart().hid; } });
  for (const n of ['pushManager', 'sync', 'periodicSync', 'backgroundFetch', 'cookies', 'paymentManager']) extend(service.ServiceWorkerRegistration.prototype, { get [n]() { return portsPart().manager(this, service.idOf(this), n); } });
  if (N.isPage()) extend(global, { get cookieStore() { windowOnly(this ?? global); return platformPart().cookieStore; } });
}
extend(Navigator.prototype, { get mediaCapabilities() { isNavigator(this); return platformPart().mediaCapabilities; }, get permissions() { isNavigator(this); return PERMISSIONS; } });
replaceable('scheduler', () => platformPart().scheduler);
HOME.when = (t, type, options) => lazily(5).when(t, type, options);
extend(EventTarget.prototype, { when(type, options = undefined) {
  const t = this ?? global, home = t === global ? HOME : typeof t === 'object' && t.window === t ? homeOf(t.EventTarget.prototype) : t instanceof EventTarget ? HOME : isA(t, 'EventTarget') ? homeOf(t) : null;
  if (!home) throw new TypeError('Illegal invocation');
  need(arguments, 1, 'when', 'EventTarget');
  return home.when(t, `${type}`, options);
} });
Object.defineProperty(EventTarget.prototype.when, 'length', { value: 1, configurable: true });
if (N.isPage()) {
  /** Attributes and methods that a part has. */
  const lend = (target, names, check) => { for (const n of names) extend(target, { get [n]() { check(this); return devicePart()[n]; } }); };
  const offer = (target, names, check) => { for (const n of names) extend(target, { get [n]() { check(this); return offersPart()[n]; } }); };
  offer(global, ['launchQueue', 'crashReport', 'styleMedia'], (t) => windowOnly(t ?? global));
  replaceable('viewport', () => offersPart().viewport);
  offer(Navigator.prototype, ['windowControlsOverlay'], isNavigator);
  if (global.isSecureContext) extend(global, { get documentPictureInPicture() { windowOnly(this ?? global); return floatPart().documents; } });
  {
    // What pages find of the browser itself, from its times as a shop for apps.
    const timing = () => { const t = performance.timing, s = (v) => v ? v / 1000 : 0; return { requestTime: s(t.requestStart || t.fetchStart), startLoadTime: s(t.fetchStart), commitLoadTime: s(t.responseStart), finishDocumentLoadTime: s(t.domContentLoadedEventEnd), finishLoadTime: s(t.loadEventEnd), firstPaintTime: s(t.responseEnd), firstPaintAfterLoadTime: 0, navigationType: 'Other', wasFetchedViaSpdy: false, wasNpnNegotiated: false, npnNegotiatedProtocol: 'unknown', wasAlternateProtocolAvailable: false, connectionInfo: 'http/1.1' }; };
    const values = (l) => Object.fromEntries(l.map((n) => [n.toUpperCase(), n]));
    global.chrome = {
      loadTimes: { loadTimes() { return timing(); } }.loadTimes,
      csi: { csi() { const t = performance.timing; return { onloadT: t.domContentLoadedEventEnd, startE: t.navigationStart, pageT: performance.now(), tran: 15 }; } }.csi,
      app: { isInstalled: false, getDetails() { return null; }, getIsInstalled() { return false; }, installState(f) { f?.('not_installed'); }, runningState() { return 'cannot_run'; }, InstallState: values(['disabled', 'installed', 'not_installed']), RunningState: values(['cannot_run', 'ready_to_run', 'running']) },
    };
  }
  if (global.isSecureContext) {
    offer(Navigator.prototype, ['bluetooth', 'login', 'managed', 'presentation', 'xr'], isNavigator);
    extend(Navigator.prototype, {
      async requestMIDIAccess(options = undefined) { isNavigator(this); return offersPart().requestMIDIAccess(options); },
      async requestMediaKeySystemAccess(keySystem, supportedConfigurations) { isNavigator(this); need(arguments, 2, 'requestMediaKeySystemAccess', 'Navigator'); return keysPart().request(keySystem, supportedConfigurations); },
      async share(data = undefined) { isNavigator(this); return offersPart().share(data); },
      canShare(data = undefined) { isNavigator(this); return offersPart().canShare(data); },
    });
    extend(global, {
      async queryLocalFonts(options = undefined) { windowOnly(this ?? global); return offersPart().queryLocalFonts(options); },
      async getScreenDetails() { windowOnly(this ?? global); return offersPart().getScreenDetails(); },
      fetchLater(input, init = undefined) { windowOnly(this ?? global); need(arguments, 1, 'fetchLater', 'Window'); return wirePart().fetchLater(input, init); },
    });
  }
  lend(Navigator.prototype, ['connection', 'geolocation', 'mediaSession', 'plugins', 'mimeTypes', 'scheduling', 'ink'], isNavigator);
  if (global.isSecureContext) {
    lend(Navigator.prototype, ['wakeLock', 'keyboard', 'virtualKeyboard', 'credentials', 'devicePosture'], isNavigator);
    extend(Navigator.prototype, {
      get clipboard() { isNavigator(this); return CLIPBOARD; },
      async getBattery() { isNavigator(this); return devicePart().getBattery(); },
      async setAppBadge(contents = undefined) { isNavigator(this); if (contents !== undefined && (+contents !== +contents || +contents < 0 || +contents > 9007199254740991 || +contents - +contents !== 0)) throw new TypeError("Failed to execute 'setAppBadge' on 'Navigator': Value is outside the 'unsigned long long' value range."); if (!N.isActive()) throw error('InvalidStateError', 'The document is not fully active.'); },
      async clearAppBadge() { isNavigator(this); if (!N.isActive()) throw error('InvalidStateError', 'The document is not fully active.'); },
      async getInstalledRelatedApps() { isNavigator(this); return []; },
      unregisterProtocolHandler(scheme, url) { isNavigator(this); need(arguments, 2, 'unregisterProtocolHandler', 'Navigator'); },
    });
    N.handlers(global, ['devicemotion', 'deviceorientation', 'deviceorientationabsolute']);
    Object.defineProperty(Navigator.prototype.setAppBadge, 'length', { value: 0, configurable: true });
  } else { delete global.Clipboard; }
  extend(Navigator.prototype, { getGamepads() {
    isNavigator(this);
    if (!N.allows('gamepad')) throw error('SecurityError', "Failed to execute 'getGamepads' on 'Navigator': Access to the feature \"gamepad\" is disallowed by permissions policy.");
    return devicePart().getGamepads();
  } });
  register('padsWanted', () => { if (N.allows('gamepad')) devicePart().watchPads(); });
  extend(global, { get speechSynthesis() { windowOnly(this ?? global); return devicePart().speechSynthesis; } });
  register('legacyEvent', (name) => devicePart().legacyEvent(name));
  replaceable('external', () => devicePart().external);
  fill(global.Document, { get featurePolicy() { return devicePart().policy(this); } });
  fill(cls('HTMLIFrameElement'), { get featurePolicy() { if (!isElementOf(this, 'iframe')) throw new TypeError('Illegal invocation'); return devicePart().policy(this); } });
  fill(cls('HTMLMediaElement'), { get remote() { if (!isMedia(this)) throw new TypeError('Illegal invocation'); return devicePart().remote(this); }, get disableRemotePlayback() { media(this); return this.hasAttribute('disableremoteplayback'); }, set disableRemotePlayback(v) { media(this); this.toggleAttribute('disableremoteplayback', !!v); } });
  if (global.isSecureContext) extend(cls('ServiceWorkerRegistration').prototype, {
    async showNotification(title, options = undefined) { const r = [this.scope, this.active]; need(arguments, 1, 'showNotification', 'ServiceWorkerRegistration'); return notePart().showFor(r[0], `${title}`, options, r[1]); },
    async getNotifications(filter = undefined) { return notePart().listFor(this.scope, filter); },
  });
}
const isElementOf = (e, name) => N.nodeKind(e) === 1 && e.localName === name;
})
