fn main() {
    if std::env::var_os("CARGO_FEATURE_FRAMEWORK_DEPENDENT").is_some() {
        // Uses the installed Microsoft.WindowsAppRuntime.2 framework package; nothing is staged.
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/app.manifest");
        println!("cargo:rerun-if-changed={manifest}");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{manifest}");
    } else {
        // Stages the Windows App SDK runtime next to the executable and embeds its manifest.
        windows_reactor_setup::as_self_contained();
    }
}
