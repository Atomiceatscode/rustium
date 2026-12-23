//! Runs a small WebAssembly module.

use rustium_js::heap::Value;
use rustium_js::vm::Vm;

/// A memory, `fib`, and `s`, which writes and adds up numbers in the memory.
const SETUP: &str = r"
const b = [0,0x61,0x73,0x6d,1,0,0,0, 1,6,1,0x60,1,0x7f,1,0x7f, 3,3,2,0,0, 5,3,1,0,16, 7,11,2,3,0x66,0x69,0x62,0,0,1,0x73,0,1, 10,0,2],
  f = [0,0x20,0,0x41,2,0x48,4,0x7f,0x20,0,5,0x20,0,0x41,1,0x6b,0x10,0,0x20,0,0x41,2,0x6b,0x10,0,0x6a,0x0b,0x0b],
  g = [1,2,0x7f, 3,0x40, 0x20,1,0x41,0xfc,0xff,3,0x71,0x20,1,0x20,2,0x6a,0x36,2,0, 0x20,2,0x20,1,0x41,0xfc,0xff,3,0x71,0x28,2,0,0x6a,0x21,2,
    0x20,1,0x41,4,0x6a,0x22,1,0x20,0,0x48,0x0d,0,0x0b,0x20,2,0x0b];
const at = b.length - 2;
b.push(f.length, ...f, g.length, ...g);
b[at] = b.length - at - 1;
const { fib, s } = new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array(b))).exports;
";

fn run(source: &str) -> String {
    let mut vm = Vm::new();
    vm.stress = true;
    let v = vm.run_script(&format!("{SETUP}{source}"), "test");
    let v = v.unwrap_or_else(|e| vm.to_string(e).map_or(Value::Undefined, Value::Str));
    let Value::Str(s) = v else { panic!("no text") };
    vm.heap.str(s).to_string()
}

#[test]
fn modules() {
    assert_eq!(run("`${fib(15)} ${s(40)} ${fib.name} ${fib.length}`"), "610 4052 0 1");
    assert_eq!(run("try { fib(1e6) } catch (e) { e.name }"), "RangeError");
    assert_eq!(run("b[at + 5] = 0x7e; `${WebAssembly.validate(new Uint8Array(b))}`"), "false");
}
