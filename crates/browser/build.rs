/// Layout and painting recurse to the depth of the page, so the main thread
/// needs more than the 1 MiB stack Windows gives it by default.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:268435456");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
