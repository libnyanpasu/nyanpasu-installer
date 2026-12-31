mod common;

use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
};

use common::{compile, ico, pe, write};
use nyanpasu_bundler::{
    PackArgs, WebView2Source,
    collect::{collect, external_binary},
    config::{self, TauriConfig},
    marker::patch_bundle_type,
    pack::{self, output_name},
    resources,
    sign::{Role, SignCommand},
};
use nyanpasu_installer_format::{EntryKind, InstallMode, PayloadReader, Placeholder, WebView2Mode};
use serde_json::json;
use tempfile::TempDir;

const TARGET: &str = "x86_64-pc-windows-msvc";

fn imported_pe(dll: &str, minor: u8) -> Vec<u8> {
    let mut bytes = pe();
    bytes[0x9a] = 14;
    bytes[0x9b] = minor;
    let put = |b: &mut [u8], at, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    // Import descriptor and its null terminator in .text; no symbols are needed
    // to establish the DLL dependency (also covers ordinal-only importers).
    put(&mut bytes, 0x188 + 8, 0x200);
    put(&mut bytes, 0x98 + 120, 0x1020);
    put(&mut bytes, 0x98 + 124, 40);
    put(&mut bytes, 0x220 + 12, 0x1060);
    bytes[0x260..0x260 + dll.len()].copy_from_slice(dll.as_bytes());
    bytes
}

#[test]
fn vc_requirement_uses_real_pe_import_descriptors_and_max_linker_minor() {
    use nyanpasu_bundler::vc_runtime::{Options, apply_override, derive, inspect_pe};
    use nyanpasu_installer_format::vc_runtime::{Architecture, Version};
    assert_eq!(inspect_pe(&pe()).unwrap(), None);
    assert_eq!(inspect_pe(b"ordinary resource").unwrap(), None);
    assert!(inspect_pe(b"MZ corrupt PE").is_err());
    for name in [
        "VCRUNTIME140.dll",
        "vcruntime140_1.DLL",
        "msvcp140.dll",
        "MSVCP140_ATOMIC_WAIT.dll",
        "concrt140.dll",
        "VCOMP140.DLL",
    ] {
        assert_eq!(
            inspect_pe(&imported_pe(name, 51)).unwrap(),
            Some(Version([14, 51, 0, 0])),
            "{name}"
        );
    }
    assert_eq!(inspect_pe(&imported_pe("msvcp120.dll", 99)).unwrap(), None);
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = [39, 51, 42]
        .into_iter()
        .map(|minor| {
            let path = dir.path().join(format!("{minor}.dll"));
            write(&path, imported_pe("vcruntime140.dll", minor));
            path
        })
        .collect();
    let req = derive(paths, Architecture::X64, &Options::default())
        .unwrap()
        .unwrap();
    assert_eq!(req.minimum, Version([14, 51, 0, 0]));
    assert_eq!(req.architecture, Architecture::X64);
    for (value, ok) in [
        ("14.50", false),
        ("14.51", true),
        ("14.51.36231.0", true),
        ("15.0", false),
    ] {
        let options = Options {
            minimum: Some(value.parse().unwrap()),
            skip: false,
        };
        let result = apply_override(Some(req.minimum), Architecture::Arm64, &options);
        assert_eq!(result.is_ok(), ok);
        if ok {
            assert_eq!(result.unwrap().unwrap().minimum, options.minimum.unwrap());
        }
    }
    assert!(
        apply_override(
            None,
            Architecture::X64,
            &Options {
                minimum: Some(req.minimum),
                skip: false
            }
        )
        .unwrap()
        .is_none()
    );
    assert!(
        apply_override(
            Some(req.minimum),
            Architecture::X64,
            &Options {
                minimum: None,
                skip: true
            }
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn vc_pack_embeds_auxiliary_and_excludes_it_from_requirement_scan() {
    use nyanpasu_bundler::pack::VcRedistSource;
    use nyanpasu_installer_format::vc_runtime::{VcRedistMode, Version};
    let (dir, mut args) = fixture();
    write(
        dir.path().join("resources/runtime.dll"),
        imported_pe("msvcp140.dll", 51),
    );
    let redist = dir.path().join("redist.exe");
    write(&redist, imported_pe("vcruntime140.dll", 99));
    // Downloaded unless asked to embed.
    let downloaded = pack::pack(&args).unwrap();
    assert_eq!(downloaded.manifest.vc_redist, Some(VcRedistMode::Download));
    assert!(
        downloaded
            .manifest
            .entries
            .iter()
            .all(|e| !e.path.starts_with(".nyanpasu-aux/vc_"))
    );
    let runtime = dir.path().join("runtime");
    write(runtime.join("msedgewebview2.exe"), pe());
    args.webview2 = WebView2Source::Fixed(Some(runtime));
    write(
        args.app_dir.join("vc_redist.x64.exe"),
        b"offline redistributable fixture",
    );
    for mode in ["auto", "embed"] {
        args.vc_redist = mode.parse().unwrap();
        assert_eq!(
            pack::pack(&args).unwrap().manifest.vc_redist,
            Some(VcRedistMode::Embed)
        );
    }
    args.vc_redist = VcRedistSource::Embed(redist);
    let packed = pack::pack(&args).unwrap();
    assert_eq!(
        packed.manifest.vc_runtime.unwrap().minimum,
        Version([14, 51, 0, 0])
    );
    assert_eq!(packed.manifest.vc_redist, Some(VcRedistMode::Embed));
    assert!(
        packed
            .manifest
            .entries
            .iter()
            .any(|e| e.kind == EntryKind::VcRedist)
    );
    write(&args.installer_config, "[vc-runtime]\nskip = true\n");
    assert!(pack::pack(&args).unwrap().manifest.vc_runtime.is_none());
}

#[test]
fn merge_fixture_overrides_and_rfc7386_semantics() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let config = config::load_tauri(
        &fixture.join("tauri.conf.json"),
        &[fixture.join("fixed-webview2.conf.json")],
    )
    .unwrap();
    assert_eq!(config.product_name, "Clash Nyanpasu");
    assert_eq!(config.bundle.windows.nsis.install_mode, InstallMode::Both);
    assert_eq!(config.bundle.resources.as_ref().map(|_| true), Some(true));
    assert_eq!(
        config.bundle.windows.webview_install_mode.unwrap().path,
        Some("WebView2".into())
    );
    let mut value = json!({"a":{"b":1,"c":2},"array":[1],"delete":1});
    config::merge_patch(&mut value, json!({"a":{"b":3},"array":[2,3],"delete":null}));
    config::merge_patch(&mut value, json!({"a":{"c":null,"d":4}}));
    assert_eq!(value, json!({"a":{"b":3,"d":4},"array":[2,3]}));
    config::merge_patch(&mut value, json!(["replace root"]));
    assert_eq!(value, json!(["replace root"]));
    config::merge_patch(&mut value, json!({"new":true}));
    assert_eq!(value, json!({"new":true}));
}

#[test]
fn external_bin_marker_and_output_names() {
    for (target, arch) in [(TARGET, "x64"), ("aarch64-pc-windows-msvc", "arm64")] {
        let file = external_binary("sidecar/clash-rs-alpha", target, Path::new("config")).unwrap();
        assert_eq!(
            file.source,
            Path::new("config").join(format!("sidecar/clash-rs-alpha-{target}.exe"))
        );
        assert_eq!(file.destination, "clash-rs-alpha.exe");
        assert_eq!(
            output_name("Test Product", "1.0.0-rc.2", target).unwrap(),
            format!("Test Product_1.0.0-rc.2_{arch}-setup.exe")
        );
    }
    assert!(output_name("Test", "1", "i686-pc-windows-msvc").is_err());
    let mut bytes = b"__TAURI_BUNDLE_TYPE_VAR_UNK xx __TAURI_BUNDLE_TYPE_VAR_UNK".to_vec();
    let len = bytes.len();
    assert_eq!(patch_bundle_type(&mut bytes).unwrap(), 2);
    assert_eq!(bytes.len(), len);
    assert_eq!(
        bytes,
        b"__TAURI_BUNDLE_TYPE_VAR_NSS xx __TAURI_BUNDLE_TYPE_VAR_NSS"
    );
    assert_eq!(patch_bundle_type(&mut bytes).unwrap(), 0);
    assert!(patch_bundle_type(&mut b"no marker".to_vec()).is_err());
}

fn fixture() -> (TempDir, PackArgs) {
    let dir = tempfile::Builder::new()
        .prefix("nyanpasu packing [fixtures] 日本語 ")
        .tempdir()
        .unwrap();
    write(dir.path().join("tauri.conf.json"), serde_json::to_vec(&json!({
        "productName":"Installer Test", "version":"2.0.0-rc.2", "identifier":"invalid.test.installer", "mainBinaryName":"test-app",
        "bundle": {"publisher":"Test Manufacturer", "resources":["resources"], "externalBin":["sidecar/helper"],
            "icon":["icons/icon.ico"], "licenseFile":"license.txt", "shortDescription":"Test description", "copyright":"Test copyright",
            "windows":{"nsis":{"installMode":"both"}}}
    })).unwrap());
    write(
        dir.path().join("installer.toml"),
        "[processes]\nnames = ['installer-test.exe']\n[app-data]\ndirs = ['{AppData}/installer-test']\n[integrations]\nrun-value = 'Installer Test Run'\nprotocols = ['installer-test']\n",
    );
    write(
        dir.path().join("app/test-app.exe"),
        [
            pe(),
            b"__TAURI_BUNDLE_TYPE_VAR_UNK __TAURI_BUNDLE_TYPE_VAR_UNK".to_vec(),
        ]
        .concat(),
    );
    write(
        dir.path().join(format!("sidecar/helper-{TARGET}.exe")),
        b"sidecar bytes",
    );
    write(dir.path().join("resources/sub/日本語.txt"), b"resource");
    write(dir.path().join("license.txt"), b"test license");
    write(dir.path().join("icons/icon.ico"), ico([10, 20, 30, 255]));
    write(dir.path().join("stub.exe"), pe());
    let args = PackArgs {
        tauri_config: Some(dir.path().join("tauri.conf.json")),
        config: vec![],
        installer_config: dir.path().join("installer.toml"),
        target: TARGET.into(),
        app_dir: dir.path().join("app"),
        stub: dir.path().join("stub.exe"),
        webview2: WebView2Source::Download,
        vc_redist: pack::VcRedistSource::Download,
        webview2_bootstrapper: None,
        out: dir.path().join("out"),
        sign_command: None,
        updater_zip: true,
    };
    (dir, args)
}

fn unpack(
    path: &Path,
) -> (
    nyanpasu_installer_format::InstallManifest,
    BTreeMap<String, Vec<u8>>,
) {
    let bytes = fs::read(path).unwrap();
    let locator = Placeholder::read(&bytes).unwrap();
    let mut reader = PayloadReader::new(Cursor::new(locator.payload(&bytes).unwrap())).unwrap();
    let manifest = reader.manifest().clone();
    let mut files = BTreeMap::new();
    while let Some(entry) = reader.next_entry().cloned() {
        let mut file = Vec::new();
        assert_eq!(
            reader.extract_next(&mut file, |_| {}).unwrap(),
            Some(entry.clone())
        );
        files.insert(entry.path, file);
    }
    reader.finish().unwrap();
    (manifest, files)
}

#[test]
fn end_to_end_all_variants_and_signing_order() {
    let (dir, mut args) = fixture();
    let signer = compile(
        dir.path(),
        r#"
        use std::{fs::OpenOptions, io::Write};
        fn main() {
            let args: Vec<_> = std::env::args().collect();
            let path = std::path::Path::new(&args[1]);
            writeln!(OpenOptions::new().create(true).append(true).open(&args[2]).unwrap(), "{}", path.file_name().unwrap().to_str().unwrap()).unwrap();
            OpenOptions::new().append(true).open(path).unwrap().write_all(b"FAKECERT").unwrap();
        }
    "#,
        "signer",
    );
    sign_sidecar(&args);
    let log = dir.path().join("sign log.txt");
    args.sign_command = Some(format!(
        "'{}' '{{file}}' '{}'",
        signer.display(),
        log.display()
    ));
    let output = pack::pack(&args).unwrap();
    assert_eq!(
        output.setup.file_name().unwrap(),
        "Installer Test_2.0.0-rc.2_x64-setup.exe"
    );
    assert_eq!(
        output.setup.parent().unwrap().file_name().unwrap(),
        "nsis-updater"
    );
    let (manifest, files) = unpack(&output.setup);
    assert_eq!(manifest, output.manifest);
    assert_eq!(manifest.manufacturer, "Test Manufacturer");
    assert!(manifest.allow_downgrades);
    assert_eq!(
        manifest.installer.app_data.dirs,
        ["{AppData}/installer-test"]
    );
    assert_eq!(
        manifest.installer.integrations.run_value.as_deref(),
        Some("Installer Test Run")
    );
    assert_eq!(
        manifest.installer.integrations.protocols,
        ["installer-test"]
    );
    assert_eq!(manifest.webview2, WebView2Mode::Download);
    assert_eq!(files["resources/sub/日本語.txt"], b"resource");
    assert_eq!(
        files["test-app.exe"],
        [
            pe(),
            b"__TAURI_BUNDLE_TYPE_VAR_NSS __TAURI_BUNDLE_TYPE_VAR_NSSFAKECERT".to_vec()
        ]
        .concat()
    );
    assert!(files["helper.exe"].ends_with(b"FAKECERT"));
    // Not in the payload: the setup's head, signed, rebuilt as the installer does.
    assert!(!files.contains_key("uninstall.exe"));
    let uninstaller = nyanpasu_installer_format::uninstaller::rebuild(
        &fs::read(&output.setup).unwrap(),
        &manifest.uninstaller.unwrap(),
    )
    .unwrap();
    assert!(uninstaller.ends_with(b"FAKECERT"));
    assert_eq!(Placeholder::read(&uninstaller).unwrap().payload_len, 0);
    assert!(
        manifest
            .entries
            .iter()
            .any(|e| e.kind == EntryKind::License)
    );
    assert_eq!(
        fs::read(args.app_dir.join("test-app.exe")).unwrap(),
        [
            pe(),
            b"__TAURI_BUNDLE_TYPE_VAR_UNK __TAURI_BUNDLE_TYPE_VAR_UNK".to_vec()
        ]
        .concat()
    );
    assert_eq!(fs::read(&args.stub).unwrap(), pe());
    let calls = fs::read_to_string(log).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "helper.exe",
            "test-app.exe",
            "uninstall.exe",
            "Installer Test_2.0.0-rc.2_x64-setup.exe"
        ]
    );
    let setup = fs::read(&output.setup).unwrap();
    assert!(setup.ends_with(b"FAKECERT"));
    let mut zip =
        zip::ZipArchive::new(fs::File::open(output.updater_zip.unwrap()).unwrap()).unwrap();
    assert_eq!(zip.len(), 1);
    let mut zipped = Vec::new();
    let mut entry = zip.by_index(0).unwrap();
    assert_eq!(
        entry.name(),
        output.setup.file_name().unwrap().to_str().unwrap()
    );
    entry.read_to_end(&mut zipped).unwrap();
    assert_eq!(zipped, setup);

    args.sign_command = None;
    args.webview2 = WebView2Source::Embed;
    let bootstrapper = dir.path().join("bootstrapper.exe");
    write(&bootstrapper, b"not executable; never launched");
    args.webview2_bootstrapper = Some(bootstrapper);
    let output = pack::pack(&args).unwrap();
    let (manifest, files) = unpack(&output.setup);
    assert_eq!(manifest.webview2, WebView2Mode::Embed);
    assert_eq!(output.setup.parent().unwrap().file_name().unwrap(), "out");
    assert_eq!(
        files[".nyanpasu-aux/MicrosoftEdgeWebview2Setup.exe"],
        b"not executable; never launched"
    );
    assert!(
        manifest
            .entries
            .iter()
            .any(|e| e.kind == EntryKind::WebView2Bootstrapper)
    );

    args.webview2 = WebView2Source::Fixed(None);
    write(dir.path().join("WebView2/msedgewebview2.exe"), pe());
    args.webview2_bootstrapper = None;
    write(
        dir.path().join("WebView2/sub/runtime.dll"),
        b"fixed runtime",
    );
    let output = pack::pack(&args).unwrap();
    let (manifest, files) = unpack(&output.setup);
    assert_eq!(manifest.webview2, WebView2Mode::Fixed);
    assert_eq!(files["WebView2/sub/runtime.dll"], b"fixed runtime");
    assert!(
        !manifest
            .entries
            .iter()
            .any(|e| e.kind == EntryKind::WebView2Bootstrapper)
    );
}

#[test]
fn resource_mapping_and_installer_placeholders() {
    let (dir, args) = fixture();
    let mut config = config::load_tauri(args.tauri_config.as_ref().unwrap(), &[]).unwrap();
    config.bundle.resources = Some(
        serde_json::from_value(json!({"resources":"mapped", "license.txt":"renamed.txt"})).unwrap(),
    );
    let files = collect(
        &(&config).into(),
        dir.path(),
        &args.app_dir,
        TARGET,
        None,
        None,
    )
    .unwrap();
    assert!(
        files
            .iter()
            .any(|f| f.destination == "mapped/sub/日本語.txt")
    );
    assert!(files.iter().any(|f| f.destination == "renamed.txt"));
    config.bundle.resources = Some(serde_json::from_value(json!(["resources/**/*.txt"])).unwrap());
    let files = collect(
        &(&config).into(),
        dir.path(),
        &args.app_dir,
        TARGET,
        None,
        None,
    )
    .unwrap();
    assert!(
        files
            .iter()
            .any(|f| f.destination == "resources/sub/日本語.txt")
    );
    write(
        dir.path().join("installer.toml"),
        "[service]\nname = 'installer-test-service'\npath = '{ProgramData}/installer-test/service.exe'\ndata-dir = '{ProgramData}/installer-test'\n",
    );
    let installer = config::load_installer(&args.installer_config).unwrap();
    assert_eq!(
        installer.service.unwrap().path,
        "{ProgramData}/installer-test/service.exe"
    );
    write(&args.installer_config, "[processes]\nname = ['typo']\n");
    assert!(config::load_installer(&args.installer_config).is_err());
}

#[test]
fn sign_template_and_pack_failure_do_not_publish_partial_setup() {
    let command = SignCommand::parse("signer --file='{file}' '{file}' --policy={role}").unwrap();
    assert_eq!(
        command
            .expand(Path::new("a b & c.exe"), Role::Setup)
            .unwrap(),
        [
            "signer",
            "--file=a b & c.exe",
            "a b & c.exe",
            "--policy=setup"
        ]
    );
    assert!(SignCommand::parse("signer missing-placeholder").is_err());
    assert!(SignCommand::parse("signer '{file}").is_err());
    assert!(SignCommand::parse("signer '{file}' '{list}'").is_err());
    assert!(SignCommand::parse("signer '{list}' {role}").is_err());
    assert!(SignCommand::parse("'{file}' sign").is_err());
    let (_dir, mut args) = fixture();
    args.sign_command = Some("nonexistent-nyanpasu-test-signer '{file}'".into());
    assert!(pack::pack(&args).is_err());
    assert!(
        fs::read_dir(args.out.join("nsis-updater"))
            .unwrap()
            .next()
            .is_none()
    );
    args.sign_command = None;
    write(args.app_dir.join("test-app.exe"), "no marker");
    assert!(pack::pack(&args).is_err());
    assert!(
        fs::read_dir(args.out.join("nsis-updater"))
            .unwrap()
            .next()
            .is_none()
    );
    args.webview2 = WebView2Source::Embed;
    assert!(matches!(
        pack::pack(&args),
        Err(pack::Error::ValidateBootstrapper)
    ));
}

fn assert_resources(bytes: &[u8], config: &TauriConfig, icon: &[u8]) {
    let image = editpe::Image::parse(bytes).unwrap();
    let resources = image.resource_directory().unwrap();
    assert_eq!(resources.get_main_icon().unwrap().unwrap(), &icon[22..]);
    let version = resources.get_version_info().unwrap().unwrap();
    assert_eq!(version.info.file_version.major, (2 << 16) | 3);
    assert_eq!(version.info.file_version.minor, 4 << 16);
    assert_eq!(version.info.product_version, version.info.file_version);
    for table in version.strings {
        for (key, expected) in [
            ("ProductName", config.product_name.as_str()),
            ("FileVersion", "2.3.4-rc.2"),
            ("ProductVersion", "2.3.4-rc.2"),
            ("FileDescription", "Test description"),
            ("LegalCopyright", "Test copyright"),
        ] {
            assert_eq!(table.strings[key], expected);
        }
    }
    assert_eq!(Placeholder::read(bytes).unwrap().payload_len, 0);
}

#[test]
fn replaces_existing_icon_group_and_version_info_in_pe() {
    let (dir, args) = fixture();
    let mut config = config::load_tauri(args.tauri_config.as_ref().unwrap(), &[]).unwrap();
    let icon_path = dir.path().join("icons/icon.ico");
    let mut bytes = resources::rewrite(&pe(), &(&config).into(), &icon_path).unwrap();
    let mut image = editpe::Image::parse(bytes.as_slice()).unwrap();
    let mut resource = image.resource_directory().unwrap().clone();
    resource
        .set_manifest("<assembly>preserved</assembly>")
        .unwrap();
    image.set_resource_directory(resource).unwrap();
    bytes = image.data().to_vec();
    config.version = "2.3.4-rc.2".into();
    config.product_name = "Replacement Product".into();
    let icon = ico([99, 88, 77, 255]);
    write(&icon_path, &icon);
    let bytes = resources::rewrite(&bytes, &(&config).into(), &icon_path).unwrap();
    assert_resources(&bytes, &config, &icon);
    let image = editpe::Image::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        image
            .resource_directory()
            .unwrap()
            .get_manifest()
            .unwrap()
            .unwrap(),
        "<assembly>preserved</assembly>"
    );
}

#[cfg(windows)]
#[test]
fn editpe_replaces_resources_in_a_real_rustc_linked_pe() {
    let (dir, args) = fixture();
    let stub = compile(
        dir.path(),
        &format!(
            r#"
        #[used]
        #[unsafe(link_section = ".nyanpld")]
        static LOCATOR: [u8; 48] = {:?};
        fn main() {{ std::hint::black_box(&LOCATOR); }}
    "#,
            nyanpasu_installer_format::placeholder::EMPTY_PLACEHOLDER
        ),
        "stub",
    );
    let mut config = config::load_tauri(args.tauri_config.as_ref().unwrap(), &[]).unwrap();
    let icon_path = dir.path().join("icons/icon.ico");
    let original = fs::read(&stub).unwrap();
    let first = resources::rewrite(&original, &(&config).into(), &icon_path).unwrap();
    write(&icon_path, ico([90, 80, 70, 255]));
    config.version = "2.3.4-rc.2".into();
    config.product_name = "Real PE replacement".into();
    let second = resources::rewrite(&first, &(&config).into(), &icon_path).unwrap();
    assert_resources(&second, &config, &fs::read(icon_path).unwrap());
    let rewritten = dir.path().join("rewritten.exe");
    write(&rewritten, &second);
    assert_windows_version(&rewritten, &config.product_name);
    // Pack the real PE as well, verifying the rebuilt resource section does not
    // invalidate the locator or the signed-then-compressed uninstall stub.
    let mut args = args;
    args.stub = stub;
    let output = pack::pack(&args).unwrap();
    unpack(&output.setup);
}

#[cfg(windows)]
fn assert_windows_version(path: &Path, product_name: &str) {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};

    #[link(name = "version")]
    unsafe extern "system" {
        fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
        fn VerQueryValueW(
            block: *const c_void,
            query: *const u16,
            value: *mut *mut c_void,
            len: *mut u32,
        ) -> i32;
    }

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // These APIs only inspect file resources; they never load or execute the PE.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), ptr::null_mut());
        assert_ne!(size, 0);
        let mut data = vec![0u8; size as usize];
        assert_ne!(
            GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()),
            0
        );
        for (query, expected) in [
            ("\\StringFileInfo\\040904b0\\ProductName", product_name),
            ("\\StringFileInfo\\040904b0\\ProductVersion", "2.3.4-rc.2"),
        ] {
            let query: Vec<u16> = query.encode_utf16().chain([0]).collect();
            let mut value = ptr::null_mut();
            let mut len = 0;
            assert_ne!(
                VerQueryValueW(data.as_ptr().cast(), query.as_ptr(), &mut value, &mut len),
                0
            );
            let text = std::slice::from_raw_parts(value.cast::<u16>(), len as usize - 1);
            assert_eq!(String::from_utf16_lossy(text), expected);
        }
        let query: Vec<u16> = "\\VarFileInfo\\Translation"
            .encode_utf16()
            .chain([0])
            .collect();
        let mut value = ptr::null_mut();
        let mut len = 0;
        assert_ne!(
            VerQueryValueW(data.as_ptr().cast(), query.as_ptr(), &mut value, &mut len),
            0
        );
        assert_eq!(len, 4);
        assert_eq!(
            std::slice::from_raw_parts(value.cast::<u16>(), 2),
            [0x0409, 0x04b0]
        );
    }
}

#[test]
fn pe_locator_ignores_overlay_literals_but_rejects_duplicate_section_blocks() {
    let mut bytes = pe();
    bytes.extend(nyanpasu_installer_format::placeholder::EMPTY_PLACEHOLDER);
    assert_eq!(Placeholder::find(&bytes), Some(0x400));
    bytes[0x430..0x460].copy_from_slice(&nyanpasu_installer_format::placeholder::EMPTY_PLACEHOLDER);
    assert!(Placeholder::find(&bytes).is_none());
    assert!(Placeholder::read(&bytes).is_err());
}

#[test]
fn arm64_fixed_explicit_and_input_validation() {
    let (dir, mut args) = fixture();
    args.target = "aarch64-pc-windows-msvc".into();
    write(
        dir.path()
            .join(format!("sidecar/helper-{}.exe", args.target)),
        b"arm sidecar",
    );
    assert!(matches!(
        pack::pack(&args),
        Err(pack::Error::ValidateStubTarget { .. })
    ));
    let mut arm_stub = pe();
    arm_stub[0x84..0x86].copy_from_slice(&0xaa64u16.to_le_bytes());
    write(&args.stub, &arm_stub);
    let runtime = dir.path().join("explicit-runtime");
    write(runtime.join("runtime.dll"), b"arm runtime");
    args.webview2 = WebView2Source::Fixed(Some(runtime.clone()));
    assert!(pack::pack(&args).is_err());
    write(runtime.join("msedgewebview2.exe"), pe());
    assert!(pack::pack(&args).is_err());
    write(runtime.join("msedgewebview2.exe"), arm_stub);
    args.webview2 = WebView2Source::Fixed(Some(runtime));
    let output = pack::pack(&args).unwrap();
    assert_eq!(
        output.setup.file_name().unwrap(),
        "Installer Test_2.0.0-rc.2_arm64-setup.exe"
    );
    let (_, files) = unpack(&output.setup);
    assert_eq!(files["helper.exe"], b"arm sidecar");
    assert_eq!(files["WebView2/runtime.dll"], b"arm runtime");

    args.webview2 = WebView2Source::Fixed(Some(dir.path().join("license.txt")));
    assert!(pack::pack(&args).is_err());
    write(
        dir.path().join("glob.json"),
        r#"{"bundle":{"resources":["resources/**/*.txt"]}}"#,
    );
    args.config = vec![dir.path().join("glob.json")];
    args.webview2 = WebView2Source::Download;
    let output = pack::pack(&args).unwrap();
    let (_, files) = unpack(&output.setup);
    assert_eq!(files["resources/sub/日本語.txt"], b"resource");
    args.stub = output.setup;
    assert!(matches!(
        pack::pack(&args),
        Err(pack::Error::ValidateBareStub { .. })
    ));
}

#[test]
fn config_overrides_are_applied_in_order_and_defaults_match_tauri() {
    let (dir, mut args) = fixture();
    write(
        dir.path().join("one.json"),
        r#"{"version":"3.0.0","bundle":{"publisher":null,"windows":{"allowDowngrades":false}}}"#,
    );
    write(
        dir.path().join("two.json"),
        r#"{"version":"4.0.0","bundle":{"windows":{"nsis":{"installMode":"perMachine"}}}}"#,
    );
    args.config = vec![dir.path().join("one.json"), dir.path().join("two.json")];
    let config = config::load_tauri(args.tauri_config.as_ref().unwrap(), &args.config).unwrap();
    assert_eq!(config.version, "4.0.0");
    assert_eq!(config.manufacturer(), "test");
    assert_eq!(config.bundle.windows.allow_downgrades, Some(false));
    assert_eq!(
        config.bundle.windows.nsis.install_mode,
        InstallMode::PerMachine
    );
    for (value, expected) in [
        ("embed", WebView2Source::Embed),
        ("download", WebView2Source::Download),
        ("fixed", WebView2Source::Fixed(None)),
        (
            "fixed=runtime dir",
            WebView2Source::Fixed(Some(PathBuf::from("runtime dir"))),
        ),
    ] {
        assert_eq!(value.parse::<WebView2Source>().unwrap(), expected);
    }
    for value in ["", "fixed=", "other"] {
        assert!(value.parse::<WebView2Source>().is_err());
    }
}

#[test]
fn cli_pack_accepts_ordered_overrides_and_bootstrapper() {
    let (dir, args) = fixture();
    write(dir.path().join("one.json"), r#"{"version":"3.0.0"}"#);
    write(dir.path().join("two.json"), r#"{"version":"4.0.0"}"#);
    write(
        dir.path().join("bootstrapper.exe"),
        b"test bootstrapper; never run",
    );
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_nyanpasu-bundler"))
        .arg("pack")
        .arg("--tauri-config")
        .arg(args.tauri_config.as_ref().unwrap())
        .arg("-c")
        .arg(dir.path().join("one.json"))
        .arg("-c")
        .arg(dir.path().join("two.json"))
        .arg("--installer-config")
        .arg(&args.installer_config)
        .arg("--target")
        .arg(&args.target)
        .arg("--app-dir")
        .arg(&args.app_dir)
        .arg("--stub")
        .arg(&args.stub)
        .args(["--webview2", "embed"])
        .arg("--webview2-bootstrapper")
        .arg(dir.path().join("bootstrapper.exe"))
        .arg("--out")
        .arg(&args.out)
        .arg("--updater-zip")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let setup = args.out.join("Installer Test_4.0.0_x64-setup.exe");
    assert_eq!(unpack(&setup).0.version, "4.0.0");
    assert!(
        args.out
            .join("Installer Test_4.0.0_x64-setup.nsis.zip")
            .exists()
    );
    assert!(
        !args
            .out
            .join("Installer Test_4.0.0_x64-setup.exe.sig")
            .exists()
    );
}

#[test]
fn production_plugin_options_parse_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("installer.toml");
    std::fs::write(
        &path,
        include_str!("../../nyanpasu-installer-e2e/sandbox/production-installer.toml"),
    )
    .unwrap();
    let options = nyanpasu_bundler::config::load_installer(&path).unwrap();
    assert_eq!(options.processes.graceful_timeout_ms, 10000);
    assert_eq!(options.processes.graceful, ["Clash Nyanpasu.exe"]);
    assert!(options.system_proxy.servers.is_empty());
    assert!(options.integrations.cli_path);
    assert_eq!(
        options.service.as_ref().unwrap().name,
        "moe.elaina.nyanpasu-service"
    );
    assert_eq!(
        options.app_data.dir_pointer.as_ref().unwrap().value,
        "AppDir"
    );
    let bytes = serde_json::to_vec(&options).unwrap();
    assert_eq!(
        serde_json::from_slice::<nyanpasu_installer_format::InstallerOptions>(&bytes).unwrap(),
        options
    );
}

#[test]
fn signers_get_each_file_role_or_one_list_per_round() {
    let (dir, mut args) = fixture();
    // Per file: logs the {role} argument and NYANPASU_SIGN_ROLE, then "signs".
    let per_file = compile(
        dir.path(),
        r#"
        use std::{fs::OpenOptions, io::Write};
        fn main() {
            let args: Vec<_> = std::env::args().collect();
            let path = std::path::Path::new(&args[1]);
            let env = std::env::var("NYANPASU_SIGN_ROLE").unwrap();
            writeln!(OpenOptions::new().create(true).append(true).open(&args[3]).unwrap(), "{} {} {}", args[2], env, path.file_name().unwrap().to_str().unwrap()).unwrap();
            OpenOptions::new().append(true).open(path).unwrap().write_all(b"FAKECERT").unwrap();
        }
    "#,
        "per_file_signer",
    );
    sign_sidecar(&args);
    let log = dir.path().join("per file.txt");
    args.sign_command = Some(format!(
        "'{}' '{{file}}' '{{role}}' '{}'",
        per_file.display(),
        log.display()
    ));
    pack::pack(&args).unwrap();
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "sidecar sidecar helper.exe",
            "app app test-app.exe",
            "uninstaller uninstaller uninstall.exe",
            "setup setup Installer Test_2.0.0-rc.2_x64-setup.exe"
        ]
    );

    // A list per round: the installed executables together, then the setup.
    let batch = compile(
        dir.path(),
        r#"
        use std::{fs::OpenOptions, io::Write};
        fn main() {
            let args: Vec<_> = std::env::args().collect();
            let mut log = OpenOptions::new().create(true).append(true).open(&args[2]).unwrap();
            writeln!(log, "round").unwrap();
            for line in std::fs::read_to_string(&args[1]).unwrap().lines() {
                let (role, path) = line.split_once('\t').unwrap();
                let path = std::path::Path::new(path);
                writeln!(log, "{} {}", role, path.file_name().unwrap().to_str().unwrap()).unwrap();
                OpenOptions::new().append(true).open(path).unwrap().write_all(b"FAKECERT").unwrap();
            }
        }
    "#,
        "batch_signer",
    );
    let log = dir.path().join("batch.txt");
    args.sign_command = Some(format!(
        "'{}' '{{list}}' '{}'",
        batch.display(),
        log.display()
    ));
    let output = pack::pack(&args).unwrap();
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "round",
            "sidecar helper.exe",
            "app test-app.exe",
            "uninstaller uninstall.exe",
            "round",
            "setup Installer Test_2.0.0-rc.2_x64-setup.exe"
        ]
    );
    assert!(fs::read(&output.setup).unwrap().ends_with(b"FAKECERT"));
}

/// Lists the fixture's sidecar under `[signing]`, as an app lists what it builds.
fn sign_sidecar(args: &PackArgs) {
    let mut config = fs::read_to_string(&args.installer_config).unwrap();
    config.push_str("[signing]\nfiles = ['helper.exe']\n");
    write(&args.installer_config, config);
}

#[test]
fn only_the_app_the_uninstaller_and_listed_files_are_signed() {
    let (dir, mut args) = fixture();
    let signer = compile(
        dir.path(),
        r#"
        use std::{fs::OpenOptions, io::Write};
        fn main() {
            let args: Vec<_> = std::env::args().collect();
            let path = std::path::Path::new(&args[1]);
            writeln!(OpenOptions::new().create(true).append(true).open(&args[3]).unwrap(), "{} {}", args[2], path.file_name().unwrap().to_str().unwrap()).unwrap();
            OpenOptions::new().append(true).open(path).unwrap().write_all(b"FAKECERT").unwrap();
        }
    "#,
        "role_signer",
    );
    let log = dir.path().join("roles.txt");
    args.sign_command = Some(format!(
        "'{}' '{{file}}' '{{role}}' '{}'",
        signer.display(),
        log.display()
    ));
    // A vendor's DLL, signed already (a certificate table entry), and a tool we build.
    let mut vendor = pe();
    vendor[0x98 + 112 + 32..0x98 + 112 + 40].copy_from_slice(&[0, 6, 0, 0, 8, 0, 0, 0]);
    write(dir.path().join("resources/wintun.dll"), &vendor);
    write(dir.path().join("resources/tool.exe"), pe());
    let base = fs::read_to_string(&args.installer_config).unwrap();
    let with = |signing: &str| write(&args.installer_config, format!("{base}{signing}"));

    // Without [signing]: the app, the uninstaller and the setup only.
    let output = pack::pack(&args).unwrap();
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "app test-app.exe",
            "uninstaller uninstall.exe",
            "setup Installer Test_2.0.0-rc.2_x64-setup.exe"
        ]
    );
    let (_, files) = unpack(&output.setup);
    assert!(!files["helper.exe"].ends_with(b"FAKECERT"));
    assert_eq!(files["resources/wintun.dll"], vendor);

    // A listed file of ours is signed, by its role.
    fs::remove_file(&log).unwrap();
    with("[signing]\nfiles = ['resources/*.exe']\n");
    let output = pack::pack(&args).unwrap();
    assert_eq!(
        fs::read_to_string(&log).unwrap().lines().next(),
        Some("resource tool.exe")
    );
    let (_, files) = unpack(&output.setup);
    assert!(files["resources/tool.exe"].ends_with(b"FAKECERT"));
    assert_eq!(files["resources/wintun.dll"], vendor);

    // Never over a vendor's signature, and never a pattern that names nothing.
    with("[signing]\nfiles = ['resources/WINTUN.dll']\n");
    assert!(matches!(
        pack::pack(&args),
        Err(pack::Error::ReplaceSignature { .. })
    ));
    with("[signing]\nfiles = ['missing.exe']\n");
    assert!(matches!(
        pack::pack(&args),
        Err(pack::Error::SelectSigned { .. })
    ));
}

#[test]
fn native_package_needs_neither_tauri_marker_nor_webview() {
    let (_dir, mut args) = fixture();
    args.tauri_config = None;
    args.webview2 = WebView2Source::None;
    args.updater_zip = false;
    write(
        &args.installer_config,
        r#"[package]
product-name="Sample"
manufacturer="Publisher"
identifier="org.example.sample"
executable="sample.exe"
version="1.0.0"
icon="icons/icon.ico"
"#,
    );
    write(args.app_dir.join("sample.exe"), pe());
    let output = pack::pack(&args).unwrap();
    let (manifest, files) = unpack(&output.setup);
    assert_eq!(manifest.webview2, WebView2Mode::None);
    assert_eq!(files["sample.exe"], pe());
    assert_eq!(manifest.installer, Default::default());
}
