/// Layout and painting recurse to the depth of the page, so the main thread
/// needs more than the 1 MiB stack Windows gives it by default.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:268435456");
        // Says which Windows it is made for. Otherwise the compatibility
        // assistant keeps an eye, and some memory, on every process.
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\rustium.manifest");
        println!("cargo:rerun-if-changed=rustium.manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
