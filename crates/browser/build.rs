/// Layout and painting recurse to the depth of the page, so the main thread
/// needs more than the 1 MiB stack Windows gives it by default.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:268435456");
        // Most pages need few of these, and loading them all takes longer
        // than such a page does.
        let late = [
            "user32", "gdi32", "advapi32", "shell32", "ole32", "oleaut32", "combase", "comdlg32", "crypt32", "d3d11", "dwmapi", "imm32", "mf", "mfplat",
            "mfreadwrite", "opengl32", "setupapi", "userenv", "uxtheme", "ws2_32", "xinput1_4", "api-ms-win-core-winrt-l1-1-0", "api-ms-win-shcore-scaling-l1-1-1",
        ];
        late.iter().for_each(|l| println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{l}.dll"));
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        // Says which Windows it is made for. Otherwise the compatibility
        // assistant keeps an eye, and some memory, on every process.
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\rustium.manifest");
        println!("cargo:rerun-if-changed=rustium.manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
