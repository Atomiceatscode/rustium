//! Shows what becomes of a shader: `wgsl FILE [ENTRY]` prints errors, or the
//! HLSL that the card gets.
use naga::{back::hlsl, valid};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let source = std::fs::read_to_string(&args[0]).expect("a file");
    let module = match naga::front::wgsl::parse_str(&source) {
        Ok(m) => m,
        Err(e) => return println!("{}", e.emit_to_string(&source)),
    };
    let info = match valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::all()).validate(&module) {
        Ok(i) => i,
        Err(e) => return println!("{}", e.emit_to_string(&source)),
    };
    if args.len() > 1 {
        let options = hlsl::Options { fake_missing_bindings: true, shader_model: hlsl::ShaderModel::V6_2, ..Default::default() };
        let mut out = String::new();
        let done = hlsl::Writer::new(&mut out, &options, &Default::default()).write(&module, &info, None);
        println!("{out}\n{:?}", done.map(|_| ()));
    } else {
        println!("fine");
    }
}
