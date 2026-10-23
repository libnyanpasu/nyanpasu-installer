//! Opt-in tests modify only randomly suffixed test-product HKCU keys and links.
#![cfg(windows)]
use nyanpasu_installer_core::{
    detect::{Hive, Key, Registry, Value},
    integration::ShortcutLocation,
    windows::WindowsRegistry,
};
use nyanpasu_installer_e2e::fixture::{Fixture, build_stub, wait_until, write};
use nyanpasu_installer_format::{InstallRecord, record::Scope};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, os::windows::fs::OpenOptionsExt, path::Path};

#[test]
#[ignore = "runs installers; modifies only the unique test product's HKCU keys/shortcuts"]
fn windows_host_matrix() {
    let stub = build_stub();
    let fake = Path::new(env!("CARGO_BIN_EXE_nyanpasu-e2e-fake-app"));
    fresh(&Fixture::new(&stub, fake));
    println!("PASS fresh /S: payload hashes, record, HKCU values, links and AUMID");
    for (raw, forwarded) in [
        (r#"/P /UPDATE /R /ARGS "a b" "/x""#, vec!["a b", "/x"]),
        ("/P /R /NS /UPDATE /ARGS a b", vec!["a", "b"]),
    ] {
        nsis_update(&Fixture::new(&stub, fake), raw, &forwarded);
        println!("PASS NSIS takeover + unelevated relaunch: {raw}");
    }
    recorded_update(&Fixture::new(&stub, fake));
    println!("PASS recorded update: obsolete files removed, user files and integrations retained");
    for delete_data in [false, true] {
        uninstall(&Fixture::new(&stub, fake), delete_data);
        println!(
            "PASS uninstall /S delete_data={delete_data}: integrations, links, files, temporary copy"
        );
    }
    rollback(&Fixture::new(&stub, fake));
    println!(
        "PASS locked-file rollback: previous tree byte-identical; stale recovery + next update"
    );
    downgrade(&Fixture::new(&stub, fake));
    println!("PASS silent downgrade denied: nonzero exit, previous tree and registry intact");
    cleanup_on_unwind(&stub, fake);
    println!(
        "PASS RAII cleanup after injected assertion unwind: registry, links, data, directories"
    );
}

fn record(case: &Fixture) -> InstallRecord {
    InstallRecord::from_json(&fs::read(case.install.join("install-manifest.json")).unwrap())
        .unwrap()
}
fn fresh(case: &Fixture) {
    let package = case.pack("2.0.0", true);
    case.install(&package.setup);
    let record = record(case);
    assert_eq!(
        record,
        InstallRecord::from_manifest(&package.manifest, Scope::CurrentUser).unwrap()
    );
    assert!(record.installer.service.is_none());
    for entry in &package.manifest.entries {
        if record.installed_paths.contains(&entry.path) {
            let bytes = fs::read(case.install.join(&entry.path)).unwrap();
            assert_eq!(bytes.len() as u64, entry.len, "{}", entry.path);
            assert_eq!(
                <[u8; 32]>::from(Sha256::digest(bytes)),
                entry.sha256,
                "{}",
                entry.path
            );
        }
    }
    assert!(case.install.join("nyanpasu-e2e-helper.exe").exists());
    assert!(!case.install.join("sidecar").exists());
    let key = case.key().unwrap();
    let dir = fs::canonicalize(&case.install).unwrap();
    let uninstaller = format!("\"{}\"", dir.join("uninstall.exe").display());
    for (name, expected) in [
        ("DisplayName", case.name.clone()),
        ("DisplayVersion", "2.0.0".into()),
        ("Publisher", "Nyanpasu E2E Tests".into()),
        (
            "DisplayIcon",
            format!("\"{}\"", dir.join(&case.binary).display()),
        ),
        ("InstallLocation", format!("\"{}\"", dir.display())),
        ("UninstallString", uninstaller.clone()),
        ("QuietUninstallString", format!("{uninstaller} /S")),
        ("MainBinaryName", case.binary.clone()),
        ("CurrentUser", "1".into()),
    ] {
        assert_eq!(key.get(name), Some(&Value::String(expected)), "{name}");
    }
    for name in ["NoModify", "NoRepair"] {
        assert_eq!(key.get(name), Some(&Value::Dword(1)));
    }
    let size = package
        .manifest
        .entries
        .iter()
        .filter(|e| record.installed_paths.contains(&e.path))
        .map(|e| e.len)
        .sum::<u64>()
        .div_ceil(1024) as u32;
    assert_eq!(key["EstimatedSize"], Value::Dword(size));
    let preferences = WindowsRegistry
        .read_key(Hive::CurrentUser, &case.product_key())
        .unwrap()
        .unwrap();
    assert_eq!(preferences[""], Value::String(dir.display().to_string()));
    assert!(preferences.contains_key("Installer Language"));
    // /S ordinary install follows the default desktop policy, like /P ordinary install.
    for location in [ShortcutLocation::StartMenu, ShortcutLocation::Desktop] {
        let link = case.link(location).unwrap();
        assert_eq!(link.target, dir.join(&case.binary));
        assert_eq!(link.app_user_model_id, case.identifier);
    }
}

fn nsis_update(case: &Fixture, raw: &str, forwarded: &[&str]) {
    let old_main = format!("{}-old.exe", case.protocol);
    write(case.install.join(&old_main), b"stale known old main");
    write(
        case.install.join("uninstall.exe"),
        b"legacy NSIS stub must never execute in UPDATE",
    );
    write(case.install.join("nyanpasu-e2e-helper.exe"), b"old helper");
    write(
        case.install.join("resources/sub/settings.txt"),
        b"old resource",
    );
    write(case.install.join("user-notes.txt"), b"keep user file");
    // NSIS template MANUPRODUCTKEY default path, quoted InstallLocation,
    // MultiUser.InstallMode as a value NAME, and MainBinaryName including .exe.
    let dir = case.install.display().to_string();
    let mut key = Key::new();
    for (name, value) in [
        ("DisplayName", case.name.clone()),
        ("DisplayVersion", "2.0.0-rc.2".into()),
        ("Publisher", "Nyanpasu E2E Tests".into()),
        ("InstallLocation", format!("\"{dir}\"")),
        ("DisplayIcon", format!("\"{dir}\\{old_main}\"")),
        ("UninstallString", format!("\"{dir}\\uninstall.exe\"")),
        ("MainBinaryName", old_main.clone()),
        ("CurrentUser", "1".into()),
    ] {
        key.insert(name.into(), Value::String(value));
    }
    for name in ["NoModify", "NoRepair"] {
        key.insert(name.into(), Value::Dword(1));
    }
    key.insert("EstimatedSize".into(), Value::Dword(42));
    WindowsRegistry
        .write_key(Hive::CurrentUser, &case.uninstall_key(), Some(&key))
        .unwrap();
    WindowsRegistry
        .write_key(
            Hive::CurrentUser,
            &case.product_key(),
            Some(&Key::from([
                ("".into(), Value::String(dir)),
                ("Installer Language".into(), Value::String("1033".into())),
            ])),
        )
        .unwrap();
    case.seed_integrations();
    assert!(!case.install.join("install-manifest.json").exists());
    let package = case.pack("2.0.0", true);
    assert!(case.run(&package.setup, raw).success());
    assert!(!case.install.join(old_main).exists());
    assert_eq!(
        sha256(&case.install.join("uninstall.exe")),
        package
            .manifest
            .entries
            .iter()
            .find(|e| e.path == "uninstall.exe")
            .unwrap()
            .sha256
    );
    assert_eq!(
        fs::read(case.install.join("user-notes.txt")).unwrap(),
        b"keep user file"
    );
    assert_eq!(record(case).product_version, "2.0.0");
    assert!(case.has_run_value());
    assert!(case.has_approved_value());
    assert!(
        WindowsRegistry
            .read_key(Hive::CurrentUser, &case.protocol_key())
            .unwrap()
            .is_some()
    );
    for location in [ShortcutLocation::StartMenu, ShortcutLocation::Desktop] {
        assert!(case.link(location).is_none());
    }
    let log = case.install.join("fake-app.json");
    wait_until("fake app relaunch record", || log.exists());
    let app: Json = serde_json::from_slice(&fs::read(log).unwrap()).unwrap();
    assert_eq!(app["argv"], serde_json::json!(forwarded));
    // An unelevated harness proves the installer adds no elevation. From an
    // elevated harness (GitHub runners, Windows Sandbox) the result depends on
    // whether an unelevated desktop shell exists to borrow a token from, which
    // these environments lack; that path is a manual check in docs/testing.md.
    if !nyanpasu_installer_core::windows::is_elevated() {
        assert_eq!(app["elevated"], false, "application must launch unelevated");
    }
    assert_eq!(
        fs::canonicalize(app["cwd"].as_str().unwrap()).unwrap(),
        fs::canonicalize(&case.install).unwrap()
    );
}

fn recorded_update(case: &Fixture) {
    write(
        case.path("resources/obsolete.txt"),
        b"old recorded resource",
    );
    case.install(&case.pack("1.0.0", true).setup);
    write(case.install.join("user-notes.txt"), b"keep");
    case.seed_integrations();
    fs::remove_file(case.path("resources/obsolete.txt")).unwrap();
    write(case.path("resources/sub/settings.txt"), b"new version");
    let setup = case.pack("2.0.0", true).setup;
    assert!(case.run(&setup, "/S /UPDATE").success());
    assert!(!case.install.join("resources/obsolete.txt").exists());
    assert_eq!(
        fs::read(case.install.join("resources/sub/settings.txt")).unwrap(),
        b"new version"
    );
    assert_eq!(
        fs::read(case.install.join("user-notes.txt")).unwrap(),
        b"keep"
    );
    assert_eq!(record(case).product_version, "2.0.0");
    assert!(case.has_run_value());
    assert!(case.has_approved_value());
    for location in [ShortcutLocation::StartMenu, ShortcutLocation::Desktop] {
        assert_eq!(
            case.link(location).unwrap().app_user_model_id,
            case.identifier
        );
    }
}

fn uninstall(case: &Fixture, delete_data: bool) {
    case.install(&case.pack("2.0.0", true).setup);
    let owned = record(case).installed_paths;
    write(case.install.join("user-notes.txt"), b"keep");
    for path in &case.data {
        write(path.join("user-settings.json"), b"test data");
    }
    write(
        case.path("custom-data/keep.txt"),
        b"custom data is not recursively deleted",
    );
    WindowsRegistry
        .write_key(
            Hive::CurrentUser,
            &case.pointer_key(),
            Some(&Key::from([(
                "AppDir".into(),
                Value::String(case.path("custom-data").display().to_string()),
            )])),
        )
        .unwrap();
    case.seed_integrations();
    seed_short_protocol_command(case);
    case.uninstall(delete_data);
    for file in owned {
        assert!(!case.install.join(file).exists());
    }
    assert_eq!(
        fs::read(case.install.join("user-notes.txt")).unwrap(),
        b"keep"
    );
    assert!(!case.has_run_value());
    assert!(!case.has_approved_value());
    assert_eq!(
        WindowsRegistry
            .read_key(Hive::CurrentUser, &case.pointer_key())
            .unwrap()
            .is_none(),
        delete_data
    );
    assert!(case.path("custom-data/keep.txt").exists());
    assert!(
        WindowsRegistry
            .read_key(Hive::CurrentUser, &case.protocol_key())
            .unwrap()
            .is_none()
    );
    for location in [ShortcutLocation::StartMenu, ShortcutLocation::Desktop] {
        assert!(case.link(location).is_none());
    }
    for path in &case.data {
        assert_eq!(path.exists(), !delete_data, "{}", path.display());
    }
}

// Volumes without 8.3 names return the original spelling; keep the normal E2E
// coverage there, and exercise an explicit alias wherever the volume supports it.
fn seed_short_protocol_command(case: &Fixture) {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::{Win32::Storage::FileSystem::GetShortPathNameW, core::PCWSTR};
    let executable = case.install.join(&case.binary);
    let wide: Vec<u16> = executable
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let required = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), None) };
    if required == 0 {
        println!("8.3 path unavailable; keeping original protocol command");
        return;
    }
    let mut short = vec![0u16; required as usize];
    let len = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut short)) };
    assert!(len > 0 && len < required);
    let short = std::path::PathBuf::from(std::ffi::OsString::from_wide(&short[..len as usize]));
    assert_eq!(
        fs::canonicalize(&short).unwrap(),
        fs::canonicalize(&executable).unwrap()
    );
    println!("Uninstall protocol command target: {}", short.display());
    WindowsRegistry
        .write_key(
            Hive::CurrentUser,
            &format!(r"{}\shell\open\command", case.protocol_key()),
            Some(&Key::from([(
                "".into(),
                Value::String(format!("\"{}\" \"%1\"", short.display())),
            )])),
        )
        .unwrap();
}

fn sha256(path: &Path) -> [u8; 32] {
    Sha256::digest(fs::read(path).unwrap()).into()
}

fn tree(root: &Path) -> BTreeMap<String, [u8; 32]> {
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, [u8; 32]>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    sha256(&path),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn rollback(case: &Fixture) {
    case.install(&case.pack("1.0.0", true).setup);
    write(case.install.join("user-notes.txt"), b"keep");
    let before = tree(&case.install);
    let registry = case.key();
    // Large installed resource keeps extraction observable. Acquire the lock AFTER
    // StopProcesses, so Restart Manager never tries to close the test runner itself.
    write(
        case.path("resources/extraction-window.bin"),
        vec![0x5a; 64 * 1024 * 1024],
    );
    write(case.path("resources/sub/settings.txt"), b"new settings");
    let setup = case.pack("2.0.0", true).setup;
    let mut running = case.spawn(&setup, "/S /UPDATE");
    wait_until("transaction staging after StopProcesses", || {
        assert!(
            running.0.try_wait().unwrap().is_none(),
            "update ended before lock injection"
        );
        fs::read_dir(&case.install).unwrap().any(|e| {
            let path = e.unwrap().path();
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".nyanpasu-txn-")
                && path.join("staging").exists()
        })
    });
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(case.install.join("resources/sub/settings.txt"))
        .unwrap();
    assert!(!running.wait().success(), "locked update must fail");
    drop(locked);
    assert_eq!(
        tree(&case.install),
        before,
        "rollback must restore every previous byte"
    );
    assert_eq!(case.key(), registry);
    // Replay a real journal shape from a process interrupted between file moves.
    let stale = case.install.join(".nyanpasu-txn-e2e-interrupted");
    write(
        stale.join("backup/resources/sub/settings.txt"),
        fs::read(case.install.join("resources/sub/settings.txt")).unwrap(),
    );
    write(
        stale.join("journal.json"),
        br#"{"original":["resources/sub/settings.txt"],"incoming":["interrupted-only.txt"]}"#,
    );
    write(
        case.install.join("resources/sub/settings.txt"),
        b"interrupted replacement",
    );
    write(
        case.install.join("interrupted-only.txt"),
        b"interrupted incoming",
    );
    assert!(case.run(&setup, "/S /UPDATE").success());
    assert!(!stale.exists());
    assert!(!case.install.join("interrupted-only.txt").exists());
    assert_eq!(record(case).product_version, "2.0.0");
    assert_eq!(
        fs::read(case.install.join("resources/sub/settings.txt")).unwrap(),
        b"new settings"
    );
}

fn downgrade(case: &Fixture) {
    case.install(&case.pack("3.0.0", true).setup);
    let before = tree(&case.install);
    let registry = case.key();
    let setup = case.pack("2.0.0", false).setup;
    assert!(!case.run(&setup, "/S /UPDATE").success());
    assert_eq!(tree(&case.install), before);
    assert_eq!(case.key(), registry);
}

fn cleanup_on_unwind(stub: &Path, fake: &Path) {
    let case = Fixture::new(stub, fake);
    case.install(&case.pack("1.0.0", true).setup);
    case.seed_integrations();
    for path in &case.data {
        write(
            path.join("unwind-test.txt"),
            b"remove even when the assertion fails",
        );
    }
    let root = case.root.path().to_owned();
    let keys = [
        case.uninstall_key(),
        case.product_key(),
        case.protocol_key(),
    ];
    let name = case.name.clone();
    let data = case.data.clone();
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = case;
        // resume_unwind exercises destructors without invoking the global panic hook.
        std::panic::resume_unwind(Box::new("injected E2E assertion failure"));
    }));
    assert!(failure.is_err());
    assert!(!root.exists(), "fixture root survived assertion unwind");
    for key in keys {
        assert!(
            WindowsRegistry
                .read_key(Hive::CurrentUser, &key)
                .unwrap()
                .is_none()
        );
    }
    use nyanpasu_installer_core::{integration::Shell, windows::WindowsShell};
    for location in [ShortcutLocation::StartMenu, ShortcutLocation::Desktop] {
        assert!(
            WindowsShell::default()
                .read_shortcut(Scope::CurrentUser, location, &name)
                .unwrap()
                .is_none()
        );
    }
    for path in data {
        assert!(!path.exists());
    }
    assert!(
        !std::process::Command::new("reg.exe")
            .args([
                "query",
                &format!(r"HKCU\{}", nyanpasu_installer_e2e::fixture::RUN_KEY),
                "/v",
                &name
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
}
