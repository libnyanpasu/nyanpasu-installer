//! Opt-in packaging check against the actual optimized stub; never launches setup.
#![cfg(windows)]
use nyanpasu_bundler::{PackArgs, WebView2Source, pack};
use nyanpasu_installer_format::{PayloadReader, Placeholder};
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn icon() -> Vec<u8> {
    let mut bytes = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
    bytes.extend(48u32.to_le_bytes());
    bytes.extend(22u32.to_le_bytes());
    for v in [40u32, 1, 2] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(32u16.to_le_bytes());
    for v in [0u32, 4, 0, 0, 0, 0] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend([30, 150, 220, 255]);
    bytes.extend([0; 4]);
    bytes
}

#[test]
#[ignore = "requires NYANPASU_INSTALLER_RELEASE_STUB; see README for safe smoke procedure"]
fn release_stub_pack_preserves_locator_and_manifest_and_sets_resources() {
    let stub = PathBuf::from(
        std::env::var_os("NYANPASU_INSTALLER_RELEASE_STUB").expect("release stub path"),
    );
    let temp = tempfile::Builder::new()
        .prefix("nyanpasu-card-c-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    let name = format!("Nyanpasu Card C Test {}", std::process::id());
    let binary = "nyanpasu-card-c-dummy";
    let source = root.join("dummy.rs");
    fs::write(
        &source,
        r#"#![windows_subsystem = "windows"]
#[used] static MARKER: [u8; 27] = *b"__TAURI_BUNDLE_TYPE_VAR_UNK";
fn main() { std::hint::black_box(&MARKER); }
"#,
    )
    .unwrap();
    let output = Command::new("rustc")
        .args(["--edition=2024", "--crate-name", "card_c_dummy"])
        .arg(&source)
        .arg("-o")
        .arg(root.join(format!("{binary}.exe")))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::create_dir(root.join("WebView2")).unwrap();
    fs::write(
        root.join("WebView2/fixture.txt"),
        "Dummy fixed-runtime fixture; never executed.",
    )
    .unwrap();
    fs::copy(
        root.join(format!("{binary}.exe")),
        root.join("WebView2/msedgewebview2.exe"),
    )
    .unwrap();
    fs::write(root.join("test.ico"), icon()).unwrap();
    fs::write(root.join("license.txt"), "Throwaway test product license").unwrap();
    fs::write(
        root.join("installer.toml"),
        "[processes]\nnames = ['nyanpasu-card-c-dummy.exe']\n",
    )
    .unwrap();
    fs::write(root.join("tauri.conf.json"), serde_json::to_vec_pretty(&json!({
        "productName":name,"version":"1.2.3","identifier":format!("invalid.nyanpasu.card-c.{}",std::process::id()),"mainBinaryName":binary,
        "bundle":{"publisher":"Nyanpasu Card C Tests","icon":["test.ico"],"licenseFile":"license.txt","shortDescription":"Throwaway installer smoke test", "windows":{"nsis":{"installMode":"currentUser"},"webviewInstallMode":{"type":"fixedRuntime","path":"WebView2"}}}
    })).unwrap()).unwrap();
    let output = pack(&PackArgs {
        tauri_config: Some(root.join("tauri.conf.json")),
        config: vec![],
        installer_config: root.join("installer.toml"),
        target: "x86_64-pc-windows-msvc".into(),
        app_dir: root.into(),
        stub,
        webview2: WebView2Source::Fixed(None),
        vc_redist: pack::VcRedistSource::Download,
        webview2_bootstrapper: None,
        out: root.join("out"),
        sign_command: None,
        updater_zip: false,
    })
    .unwrap();
    let bytes = fs::read(&output.setup).unwrap();
    let locator = Placeholder::read(&bytes).unwrap();
    assert!(locator.payload_len > 0);
    let mut reader = PayloadReader::new(locator.payload(&bytes).unwrap()).unwrap();
    assert_eq!(reader.manifest().product_name, name);
    assert!(reader.manifest().installer.service.is_none());
    assert_eq!(reader.manifest().installer.integrations, Default::default());
    while reader.next_entry().is_some() {
        reader.extract_next(&mut io::sink(), |_| {}).unwrap();
    }
    reader.finish().unwrap();
    let pe = editpe::Image::parse(&bytes).unwrap();
    let resources = pe.resource_directory().unwrap();
    assert!(resources.get_main_icon().unwrap().is_some());
    let version = resources.get_version_info().unwrap().unwrap();
    assert_eq!(version.strings[0].strings["ProductName"], name);
    assert_eq!(version.strings[0].strings["ProductVersion"], "1.2.3");
    let manifest = resources.get_manifest().unwrap().unwrap();
    for expected in [
        "asInvoker",
        "PerMonitorV2",
        "Microsoft.Windows.Common-Controls",
        "8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a",
    ] {
        assert!(manifest.contains(expected), "missing {expected}");
    }
    if let Some(destination) = std::env::var_os("NYANPASU_INSTALLER_SMOKE_DESCRIPTOR") {
        // The caller explicitly requests retention for the separate /S smoke run.
        let descriptor = json!({"root":root,"setup":output.setup,"installDir":root.join("installed"),"productName":name});
        fs::write(
            Path::new(&destination),
            serde_json::to_vec_pretty(&descriptor).unwrap(),
        )
        .unwrap();
        println!("Retained throwaway fixture: {}", temp.keep().display());
    }
}
