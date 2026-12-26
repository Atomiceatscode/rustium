(function (N, global, T) {
'use strict';
// Pictures in pictures: videos, and whole documents, in small windows that stay
// above the others.
const { Object, Reflect, Promise, Event, Math, setTimeout, error, need, dictionary, call, RangeError, TypeError } = T;
const { read, REQUIRED, uint, flag, event, shapes } = T.makers();
const out = {}, document = global.document;

// ---- videos (https://w3c.github.io/picture-in-picture/) -------------------

const FLOATING = 1 << 15;
const { PictureInPictureWindow } = shapes(`
PictureInPictureWindow : EventTarget | width height onresize!`, { PictureInPictureWindow: { width: (s) => s.size[0], height: (s) => s.size[1] } });
const PictureInPictureEvent = event('PictureInPictureEvent', [['pictureInPictureWindow', (v) => { if (!PictureInPictureWindow.is(v)) throw new TypeError("Failed to convert value to 'PictureInPictureWindow'."); return v; }, REQUIRED]]);
/** The video that floats, and its window. */
let now = null;
/** A third of a small screen, in the shape of the video. */
const sizeFor = (e) => {
  const w = e.videoWidth || 16, h = e.videoHeight || 9, k = Math.min(480 / w, 270 / h);
  return [Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k))];
};
const tell = (e, type, w) => N.fire(e, new PictureInPictureEvent(type, { bubbles: true, pictureInPictureWindow: w }));
const exit = () => {
  const { video, window, state, follow } = now;
  now = out.video = null;
  state.size = [0, 0];
  video.removeEventListener('resize', follow);
  N.setFlags(video, FLOATING, 0);
  tell(video, 'leavepictureinpicture', window);
  if (!video.isConnected) setTimeout(() => { if (!video.isConnected) video.pause(); });
};
const refuse = (name, why) => error(name, `Failed to execute 'requestPictureInPicture' on 'HTMLVideoElement': ${why}`);
const check = (e) => {
  if (e.readyState === 0) throw refuse('InvalidStateError', 'Metadata for the video element are not loaded yet.');
  if (e.videoWidth === 0) throw refuse('InvalidStateError', 'The video element has no video track.');
  if (e.disablePictureInPicture) throw refuse('InvalidStateError', '"disablePictureInPicture" attribute is present.');
};
out.video = null;
out.enabled = () => N.isActive() && N.mayFloat() && N.allows('picture-in-picture');
out.request = async (e) => {
  if (!N.isActive()) throw refuse('InvalidStateError', 'The document is not fully active.');
  if (!N.allows('picture-in-picture')) throw refuse('SecurityError', 'Access to the feature "picture-in-picture" is disallowed by permissions policy.');
  if (!N.mayFloat()) throw refuse('NotSupportedError', 'Picture-in-Picture is not available.');
  check(e);
  if (!now) {
    if (N.activation() < 2) throw refuse('NotAllowedError', 'Must be handling a user gesture if there isn\'t already an element in Picture-in-Picture.');
    N.useActivation();
  }
  await new Promise((f) => setTimeout(f));
  check(e);
  if (now?.video === e) return now.window;
  if (now) exit();
  const state = { size: sizeFor(e) }, window = PictureInPictureWindow(state);
  const follow = () => { const size = sizeFor(e); if (size[0] === state.size[0] && size[1] === state.size[1]) return; state.size = size; N.fire(window, 'resize'); };
  // What was told of the other one may have changed all this.
  if (now) exit();
  now = { video: e, window, state, follow };
  out.video = e;
  e.addEventListener('resize', follow);
  N.setFlags(e, FLOATING, FLOATING);
  tell(e, 'enterpictureinpicture', window);
  return window;
};
out.exit = async () => {
  if (!now) throw error('InvalidStateError', "Failed to execute 'exitPictureInPicture' on 'Document': There is no Picture-in-Picture element in this document.");
  exit();
};
/** A video may not float any more. */
out.stop = (e) => { if (now?.video === e) exit(); };
out.none = () => { throw error('InvalidStateError', "Failed to execute 'exitPictureInPicture' on 'Document': There is no Picture-in-Picture element in this document."); };
out.end = () => { if (now) exit(); };
/** What a document or shadow root may know of the video. */
out.within = (root) => {
  let e = now?.video ?? null;
  if (e && root !== document && !root.host.isConnected) return null;
  for (let r; e && (r = e.getRootNode()) !== root; e = r.host) if (!r.host) return root === document ? e : null;
  return e;
};

// ---- documents (https://wicg.github.io/document-picture-in-picture/) ------

if (global.isSecureContext) {
  let open = null;
  const windowOf = (v) => { if (v === null || typeof v !== 'object' || v.window !== v) throw new TypeError("Failed to convert value to 'Window'."); return v; };
  const DocumentPictureInPictureEvent = event('DocumentPictureInPictureEvent', [['window', windowOf, REQUIRED]]);
  const big = (v) => { v = +v; if (v - v !== 0 || (v = Math.trunc(v)) < 0 || v > 9007199254740991) throw new TypeError("Value is outside the 'unsigned long long' value range."); return v; };
  const no = (name, why) => error(name, `Failed to execute 'requestWindow' on 'DocumentPictureInPicture': ${why}`);
  const { DocumentPictureInPicture } = shapes(`
DocumentPictureInPicture : EventTarget | requestWindow{0 window onenter!`, { DocumentPictureInPicture: {
    requestWindow(s, options = undefined) {
      const o = read(options, 'DocumentPictureInPictureOptions', [['disallowReturnToOpener', flag, false], ['height', big, 0], ['preferInitialWindowPlacement', flag, false], ['width', big, 0]]);
      if (!N.isActive() || N.window('floats')) throw no('NotAllowedError', 'Opening a PiP window from a PiP window is not allowed');
      if (global.top !== global.self) throw no('NotAllowedError', 'Opening a PiP window is only allowed from a top-level browsing context');
      if (N.activation() < 2) throw no('NotAllowedError', 'Document PiP requires user activation');
      if (!o.width !== !o.height) throw new RangeError("Failed to execute 'requestWindow' on 'DocumentPictureInPicture': Height and width must be both specified or both omitted.");
      const w = N.floatWindow(o.width, o.height, o.preferInitialWindowPlacement, document.compatMode === 'BackCompat');
      if (!w) throw no('InvalidStateError', 'Could not open a PiP window');
      N.useActivation();
      open = w;
      setTimeout(() => N.fire(this, new DocumentPictureInPictureEvent('enter', { window: w })));
      return w;
    },
    window: () => { if (open?.closed) open = null; return open; },
  } });
  out.documents = DocumentPictureInPicture({});
}
return out;
})
