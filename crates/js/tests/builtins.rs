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
    ] {
        assert_eq!(run(source), want, "{source}");
    }
}
