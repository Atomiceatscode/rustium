// ---- moving streams to other worlds ---------------------------------------

let portTalk;
// A stream that moves leaves a pipe behind, whose two ends talk through a pair
// of message ports: https://streams.spec.whatwg.org/#transferrable-streams.
{
  const { pending, resolve, react, nothing, resolvedWith, rejectedWith, handled } = streams;
  /** Opens a port that gets messages of a kind and a value. */
  const talk = (id, hear) => {
    const close = () => { mail.delete(id); N.portClose(id); };
    const say = (kind, value) => N.portPost(id, pack([kind, value], [], "'postMessage' on 'MessagePort'"));
    /** An error that cannot be copied is told instead of the value. */
    const tell = (kind, value) => { try { say(kind, value); } catch (e) { try { say('error', e); } catch {} return e; } return null; };
    mail.set(id, (list) => {
      if (!list) { mail.delete(id); return; }
      let m;
      try { [m] = unpack(list); } catch { m = ['error', error('DataCloneError', 'A chunk could not be read.')]; tell(...m); close(); }
      hear(...m);
    });
    N.portOpen(id);
    return { tell, close };
  };
  portTalk = talk;
  /** What is written to this comes out at the other end. */
  const intoPort = (id) => {
    let wanted = pending();
    const go = () => { if (wanted) resolve(wanted); wanted = null; };
    const s = streams.createWritable({
            write(chunk) {
        const p = pending();
        react(wanted ?? nothing(), () => {
          wanted = pending();
          const e = port.tell('chunk', chunk);
          if (e) { port.close(); resolve(p, rejectedWith(e)); } else resolve(p);
        });
        return p;
      },
      close() { port.tell('close'); port.close(); return nothing(); },
      abort(reason) { const e = port.tell('error', reason); port.close(); return e ? rejectedWith(e) : nothing(); },
    });
    const port = talk(id, (kind, value) => {
      if (kind === 'pull') go();
      else if (kind === 'error') { s.controller.failIfNeeded(value); go(); }
    });
    return s;
  };
  const outOfPort = (id) => {
    const s = streams.createReadable({
      mark: 0,
      pull() { port.tell('pull'); return nothing(); },
      cancel(reason) { const e = port.tell('error', reason); port.close(); return e ? rejectedWith(e) : nothing(); },
    });
    const port = talk(id, (kind, value) => {
      if (s.state !== 'readable') return;
      if (kind === 'chunk') s.controller.enqueue(value);
      else if (kind === 'close') { s.controller.close(); port.close(); }
      else if (kind === 'error') { s.controller.fail(value); port.close(); }
    });
    return s;
  };
  const busy = (yes) => { if (yes) throw error('DataCloneError', 'A locked stream cannot be transferred.'); };
  const sendReadable = (s, put) => { busy(streams.isLocked(s)); const [a, b] = N.ports(); handled(streams.pipe(s, intoPort(a))); N.portGive(b); put.raw(b); };
  const sendWritable = (s, put) => { busy(s.writer); const [a, b] = N.ports(); handled(streams.pipe(outOfPort(a), s)); N.portGive(b); put.raw(b); };
  const take = (raw) => { const id = raw(); N.portTake(id); return id; };
  moves('ReadableStream', streams.isReadable, (o) => streams.isLocked(streams.readableOf(o)), (o, put) => sendReadable(streams.readableOf(o), put), (raw) => streams.wrapReadable(outOfPort(take(raw))));
  moves('WritableStream', streams.isWritable, (o) => !!streams.writableOf(o).writer, (o, put) => sendWritable(streams.writableOf(o), put), (raw) => streams.wrapWritable(intoPort(take(raw))));
  moves('TransformStream', streams.isTransform, (o) => { const t = streams.transformOf(o); return streams.isLocked(t.readable) || !!t.writable.writer; },
    (o, put) => { const t = streams.transformOf(o); sendReadable(t.readable, put); sendWritable(t.writable, put); },
    (raw) => { const readable = outOfPort(take(raw)); return streams.wrapTransform({ readable, writable: intoPort(take(raw)) }); });
}
