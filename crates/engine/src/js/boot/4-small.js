// ---- small members of the interfaces of pages -----------------------------

if (N.isPage()) {
  const accessor = (cls, name, { get, set }) => extend(cls.prototype, set ? { get [name]() { return get.call(this); }, set [name](v) { set.call(this, v); } } : { get [name]() { return get.call(this); } });
  for (const [name, attr] of [['fgColor', 'text'], ['linkColor', 'link'], ['vlinkColor', 'vlink'], ['alinkColor', 'alink'], ['bgColor', 'bgcolor']]) {
    accessor(Document, name, { get() { return this.body?.getAttribute(attr) ?? ''; }, set(v) { this.body?.setAttribute(attr, v === null ? '' : v); } });
  }
  const isXml = (d) => d.contentType !== 'text/html';
  extend(Document.prototype, {
    get xmlVersion() { return isXml(this) ? '1.0' : null; },
    set xmlVersion(v) { if (!isXml(this) || `${v}` !== '1.0') throw error('NotSupportedError', 'This document type does not support XML versions.'); },
    get xmlEncoding() { return null; },
    get xmlStandalone() { return false; },
    set xmlStandalone(v) { if (!isXml(this)) throw error('NotSupportedError', 'This document type does not support standalone status.'); },
  });
  const reflect = (cls, name, attr, flag) => accessor(cls, name, flag
    ? { get() { return this.hasAttribute(attr); }, set(v) { this.toggleAttribute(attr, !!v); } }
    : { get() { return this.getAttribute(attr) ?? ''; }, set(v) { this.setAttribute(attr, v); } });
  for (const c of [HTMLElement, cls('SVGElement'), cls('MathMLElement')]) { reflect(c, 'focusGroup', 'focusgroup'); reflect(c, 'focusGroupStart', 'focusgroupstart', true); }
  reflect(cls('SVGScriptElement'), 'async', 'async', true);
  reflect(cls('SVGStyleElement'), 'disabled', 'disabled', true);
  reflect(cls('HTMLMediaElement'), 'disableRemotePlayback', 'disableremoteplayback', true);
  reflect(cls('HTMLInputElement'), 'incremental', 'incremental', true);
  extend(HTMLElement.prototype, {
    get autocorrect() {
      if (isTag(this, 'input') && ['url', 'email', 'password'].includes(this.type)) return false;
      const own = this.getAttribute('autocorrect') ?? this.form?.getAttribute?.('autocorrect');
      return own?.toLowerCase() !== 'off';
    },
    set autocorrect(v) { this.setAttribute('autocorrect', v ? 'on' : 'off'); },
    get writingSuggestions() {
      for (let e = this; e; e = e.parentElement) { const v = e.getAttribute('writingsuggestions')?.toLowerCase(); if (v !== undefined) return v === 'false' ? 'false' : 'true'; }
      return 'true';
    },
    set writingSuggestions(v) { this.setAttribute('writingsuggestions', v); },
  });
  // Older pages count a notch of the wheel as 120, the other way around.
  const turned = (e, d) => d ? Math.round(-d * (e.isTrusted ? 1.2 : 1)) : 0;
  extend(cls('WheelEvent').prototype, {
    get wheelDeltaX() { return turned(this, this.deltaX); }, get wheelDeltaY() { return turned(this, this.deltaY); },
    get wheelDelta() { return turned(this, this.deltaY) || turned(this, this.deltaX); },
  });
  extend(cls('InputEvent').prototype, { getTargetRanges() {
    if (!(this instanceof cls('InputEvent'))) throw new TypeError('Illegal invocation');
    const at = this.currentTarget;
    return [...targetRanges.get(this) ?? []].filter((r) => { const root = r.startContainer.getRootNode(); return !(root instanceof ShadowRoot) || !at?.getRootNode || root.contains(at); });
  } });
  extend(cls('Selection').prototype, {
    getComposedRanges(options = undefined) {
      const { shadowRoots = [] } = dictionary(options, 'GetComposedRangesOptions'), known = sequence(shadowRoots);
      if (!this.rangeCount) return [];
      // Trees that the caller does not know are seen from outside.
      const out = (n, i, end) => {
        for (let root; (root = n.getRootNode()).host && !known.some((k) => holdsDeeply(root, k));) { const h = root.host; n = h.parentNode; i = [...n.childNodes].indexOf(h) + (end ? 1 : 0); }
        return [n, i];
      };
      const r = this.getRangeAt(0), [startContainer, startOffset] = out(r.startContainer, r.startOffset, false), [endContainer, endOffset] = out(r.endContainer, r.endOffset, true);
      return [new global.StaticRange({ startContainer, startOffset, endContainer, endOffset })];
    },
  });
  N.handlers(ShadowRoot.prototype, ['slotchange']);
  N.handlers(Element.prototype, ['beforecopy', 'beforecut', 'beforepaste', 'search', 'fullscreenchange', 'fullscreenerror', 'webkitfullscreenchange', 'webkitfullscreenerror']);
  N.handlers(Document.prototype, ['beforecopy', 'beforecut', 'beforepaste', 'search', 'freeze', 'resume', 'prerenderingchange', 'pointerlockchange', 'pointerlockerror', 'webkitfullscreenchange', 'webkitfullscreenerror', 'pointerrawupdate']);
  for (const c of [HTMLElement, cls('SVGElement'), cls('MathMLElement')]) N.handlers(c.prototype, ['pointerrawupdate']);
  N.handlers(global, ['search', 'appinstalled', 'beforeinstallprompt', 'pointerrawupdate']);
  extend(global, { webkitRequestAnimationFrame(f) { return global.requestAnimationFrame(f); }, webkitCancelAnimationFrame(i) { global.cancelAnimationFrame(i); } });
  replaceable('offscreenBuffering', () => true);
  Object.defineProperty(global, 'offscreenBuffering', { enumerable: false });
}
extend(Blob.prototype, { textStream() { return this.stream().pipeThrough(new global.TextDecoderStream()); } });

