fn main() {
    // Same application manifest for every PoC except reactor; see docs/plan §2.2.
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/app.manifest");
    println!("cargo:rerun-if-changed={manifest}");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{manifest}");
    slint_build::compile("ui/main.slint").unwrap();
}
