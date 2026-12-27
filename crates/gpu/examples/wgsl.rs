//! Shows what becomes of shaders: `wgsl FILE hlsl` prints the HLSL that the
//! card gets, `wgsl FILE...` or `wgsl DIRECTORY` what is wrong with them.
use naga::{back::hlsl, valid};

fn check(source: &str) -> Result<(naga::Module, valid::ModuleInfo), String> {
    let module = naga::front::wgsl::Frontend::new_with_options(naga::front::wgsl::Options::new()).parse(source).map_err(|e| e.emit_to_string(source))?;
    let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::all()).validate(&module).map_err(|e| e.emit_to_string(source))?;
    Ok((module, info))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.get(1).is_some_and(|a| a == "hlsl") {
        let source = std::fs::read_to_string(&args[0]).expect("a file");
        let (module, info) = check(&source).unwrap_or_else(|e| panic!("{e}"));
        let options = hlsl::Options { fake_missing_bindings: true, shader_model: hlsl::ShaderModel::V6_2, ..Default::default() };
        let mut out = String::new();
        let done = hlsl::Writer::new(&mut out, &options, &Default::default()).write(&module, &info, None);
        return println!("{out}\n{:?}", done.map(|_| ()));
    }
    let files: Vec<_> = args.iter().flat_map(|a| match std::fs::read_dir(a) {
        Ok(d) => d.flatten().map(|f| f.path()).collect(),
        Err(_) => vec![a.into()],
    }).collect();
    let mut wrong = 0;
    for f in &files {
        if let Err(e) = check(&std::fs::read_to_string(f).unwrap_or_default()) {
            wrong += 1;
            println!("=== {}\n{e}", f.display());
        }
    }
    println!("{wrong} of {} are wrong", files.len());
}
