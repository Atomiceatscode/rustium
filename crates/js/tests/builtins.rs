//! Small checks of newer built-ins and of the interpreter's quick paths.

use rustium_js::heap::Value;
use rustium_js::vm::Vm;

/// Runs a script, then its jobs, and gives the text of the global `out`.
fn run(source: &str) -> String {
    let mut vm = Vm::new();
    if let Err(e) = vm.run_script(source, "test") {
        let e = vm.to_string(e).unwrap_or_else(|_| panic!("error without text"));
        panic!("{source}: {}", vm.heap.str(e));
    }
    vm.run_jobs();
    let v = vm.run_script("String(out)", "test").unwrap_or(Value::Undefined);
    let Value::Str(s) = v else { panic!("{source}: no result") };
    vm.heap.str(s).to_string()
}

#[test]
fn builtins() {
    for (source, want) in [
        ("var out = [...[1, 2, 3].values().chunks(2)].join('|')", "1,2|3"),
        ("var out = [...[1, 2, 3].values().windows(2)].join('|')", "1,2|2,3"),
        ("var out = [...Iterator.zip([[1, 2], [3]], { mode: 'longest', padding: [0, 9] })].join('|')", "1,3|2,9"),
        ("var out = JSON.stringify([...Iterator.zipKeyed({ a: [1], b: [2, 3] })])", r#"[{"a":1,"b":2}]"#),
        ("var out; Promise.allKeyed({ a: Promise.resolve(1), b: 2 }).then(r => out = JSON.stringify(r))", r#"{"a":1,"b":2}"#),
        ("var out = JSON.parse('[1.0, 12345678901234567890]', (k, v, c) => c.source ?? v).join()", "1.0,12345678901234567890"),
        ("var out = [parseInt('zz', 36), parseInt('102', 3), parseInt('ff', 16)].join()", "1295,11,255"),
        ("var out = ''; { using a = { [Symbol.dispose]() { out += 'a' } }, b = { [Symbol.dispose]() { out += 'b' } }; out += 'x' }", "xba"),
        ("var b = new ArrayBuffer(2).transferToImmutable(), out = 0; try { new Uint8Array(b).fill(1) } catch (e) { out = e.name }", "TypeError"),
    ] {
        assert_eq!(run(source), want, "{source}");
    }
}

#[test]
fn quick_paths() {
    for (source, want) in [
        // Overflow of small whole numbers, and minus zero.
        ("var x = 2147483647; x++; var out = [x, x | 0, 1 / (0 * -1), -7 % 7 === 0 && 1 / (-7 % 7)].join()", "2147483648,-2147483648,-Infinity,-Infinity"),
        // A property that is replaced after its place was remembered.
        ("function f(o) { return o.a } class A { get a() { return 1 } } var o = new A, r = []; for (var i = 0; i < 4; i++) { if (i == 2) Object.defineProperty(o, 'a', { value: 5 }); r.push(f(o)) } var out = r.join()", "1,1,5,5"),
        ("var t = new Uint8Array(2); t[0] = 300; t[5] = 1; t[1] = -1; var out = [t[0], t[1], t[5], t.length].join()", "44,255,,2"),
        ("var s = 'aé€', out = ''; for (var i = 0; i <= s.length; i++) out += s[i] + s.charCodeAt(i) + ' '", "a97 é233 €8364 NaN "),
        ("var out = 1, f = (r = (async e => (await g(e)).x)) => {}, g = (a, r = async e => await a) => r", "1"),
        ("var a = []; a[0] = 1; a[3] = 2; Array.prototype[1] = 'p'; var out = a.join() + a.length; delete Array.prototype[1]", "1,p,,24"),
        // Names that are worked out, on all kinds of values.
        ("var k = 'len' + 'gth', r = []; for (var v of ['abc', new String('ab'), [1], Object.create(Array.prototype), new Uint8Array(4), x => x, 5, 'q']) { r.push(v[k], v.length) } var out = r.join()", "3,3,2,2,1,1,0,0,4,4,1,1,,,1,1"),
        ("function A() {} var k = 'm', a = new A, r = [a[k], a[k]]; A.prototype.m = 1; r.push(a[k]); Object.prototype.z = 2; r.push(a['z']); A.prototype.z = 3; r.push(a['z']); delete A.prototype.z; r.push(a['z']); a.m = 4; r.push(a[k]); delete a.m; r.push(a[k]); delete Object.prototype.z; r.push(a['z']); var out = r.join()", ",,1,2,3,2,4,1,"),
        // Sorting is stable, whatever is in order already.
        ("var a = Array.from({ length: 500 }, (_, i) => [i < 200 ? i >> 3 : i < 350 ? 400 - i : i * 7919 % 31, i]); a.sort((x, y) => x[0] - y[0]); var out = a.every((x, i) => !i || a[i - 1][0] < x[0] || a[i - 1][0] === x[0] && a[i - 1][1] < x[1]) + '' + new Set(a.map(x => x[1])).size", "true500"),
        // Names that are worked out, on all kinds of values.
        ("var k = 'len' + 'gth', r = []; for (var v of ['abc', new String('ab'), [1], Object.create(Array.prototype), new Uint8Array(4), x => x, 5, 'q']) { r.push(v[k], v.length) } var out = r.join()", "3,3,2,2,1,1,0,0,4,4,1,1,,,1,1"),
        ("function A() {} var k = 'm', a = new A, r = [a[k], a[k]]; A.prototype.m = 1; r.push(a[k]); Object.prototype.z = 2; r.push(a['z']); A.prototype.z = 3; r.push(a['z']); delete A.prototype.z; r.push(a['z']); a.m = 4; r.push(a[k]); delete a.m; r.push(a[k]); delete Object.prototype.z; r.push(a['z']); var out = r.join()", ",,1,2,3,2,4,1,"),
        // Sorting is stable, whatever is in order already.
        ("var a = Array.from({ length: 500 }, (_, i) => [i < 200 ? i >> 3 : i < 350 ? 400 - i : i * 7919 % 31, i]); a.sort((x, y) => x[0] - y[0]); var out = a.every((x, i) => !i || a[i - 1][0] < x[0] || a[i - 1][0] === x[0] && a[i - 1][1] < x[1]) + '' + new Set(a.map(x => x[1])).size", "true500"),
    ] {
        assert_eq!(run(source), want, "{source}");
    }
}

/// New things that only old ones refer to outlive collections, however they
/// got there.
#[test]
fn old_and_new() {
    let source = r#"
        function litter() { let n = 0; for (let i = 0; i < 1e5; i++) n += [i, { i }].length; return n }
        class A { #p; constructor() { this.a = 0 } set(v) { this.#p = v } get() { return this.#p } }
        const plain = { a: 0 }, bare = {}, list = [0, 0], growing = [], keyed = {}, map = new Map, set = new Set, weak = new WeakMap, key = {};
        const priv = new A, late = Promise.withResolvers(), proto = {}, child = Object.create(proto), sealed = Object.seal({ a: 0 });
        let kept = 0, wants = [], sum = [];
        const write = v => { kept = { v } };
        const inner = (() => { let x = 0, y = 0; return { put(v) { x = { v }; y = 'y' + v }, get: () => x.v + y } })();
        function* walk() { let last = {}; for (;;) last = { v: yield last.v } }
        const w = walk(); w.next();
        late.promise.then(o => sum.push(o.v));
        var out = '';
        for (let round = 0; round < 40; round++) {
            litter();
            const v = 'v' + round;
            plain.a = { v }; bare['k' + round] = { v }; list[1] = { v }; growing[round] = { v }; growing.push({ v }); growing.length--;
            keyed[v] = { v }; map.set(round, { v }); set.add({ v }); weak.set(key, { v }); write(v); inner.put(v); priv.set({ v }); w.next(v);
            proto.x = { v }; Object.setPrototypeOf(child, { v }); sealed.a = { v }; Object.defineProperty(plain, 'd', { value: { v }, configurable: true });
            const ref = new WeakRef(plain.a);
            litter();
            const all = [plain.a.v, bare['k' + round].v, list[1].v, growing[round].v, keyed[v].v, map.get(round).v, [...set].at(-1).v, weak.get(key).v,
                kept.v, inner.get(), priv.get().v, w.next(v).value, proto.x.v, child.v, sealed.a.v, plain.d.v, ref.deref().v];
            if (new Set(all.map(x => x.slice(0, v.length))).size !== 1) out += round + ': ' + all.join() + ' ';
        }
        late.resolve({ v: 1 });
        out += growing.every((x, i) => x.v === 'v' + i) + ' ' + Object.keys(bare).every(k => 'k' + bare[k].v.slice(1) === k) + ' ' + map.size + ' ' + set.size;
    "#;
    assert_eq!(run(&format!("{{{source}}}")), "true true 40 40");
}
