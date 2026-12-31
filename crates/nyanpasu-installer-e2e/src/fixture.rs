//! Test identities and real packaging inputs shared by host tests and Sandbox preparation.
use nyanpasu_bundler::{PackArgs, PackOutput, WebView2Source, pack};
use nyanpasu_installer_core::{
    detect::{Hive, Key, Registry, Value},
    integration::{Shell, ShortcutLocation},
    model::Scope,
    plugins::Folders,
    windows::{KnownFolders, WindowsRegistry, WindowsShell},
};
use serde_json::{Value as Json, json};
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};
use strum::IntoEnumIterator;
use tempfile::TempDir;

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const TARGET: &str = "x86_64-pc-windows-msvc";

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Build a dev stub unless the caller supplies an already-built one.
pub fn build_stub() -> PathBuf {
    if let Some(path) = std::env::var_os("NYANPASU_E2E_STUB") {
        return PathBuf::from(path).canonicalize().unwrap();
    }
    let status = Command::new("cargo")
        .current_dir(workspace())
        .args([
            "build",
            "-p",
            "nyanpasu-installer",
            "--config",
            "build.rustc-wrapper=''",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "build the real stub");
    let metadata = Command::new("cargo")
        .current_dir(workspace())
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .unwrap();
    assert!(metadata.status.success());
    let metadata: Json = serde_json::from_slice(&metadata.stdout).unwrap();
    Path::new(metadata["target_directory"].as_str().unwrap()).join("debug/nyanpasu-installer.exe")
}

pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn wait_until(description: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out: {description}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Kill/wait only the exact child started by the test, including on panic.
pub struct Running(pub Child);
impl Running {
    pub fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "installer child {} timed out",
                self.0.id()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Owns every host mutation. Constructed before any registry, shortcut or data writes.
pub struct Fixture {
    pub root: TempDir,
    pub name: String,
    pub identifier: String,
    pub binary: String,
    pub protocol: String,
    pub install: PathBuf,
    pub data: Vec<PathBuf>,
    pub stub: PathBuf,
}
impl Fixture {
    pub fn new(stub: &Path, fake_app: &Path) -> Self {
        let root = tempfile::Builder::new()
            .prefix("nyanpasu-e2e-")
            .tempdir()
            .unwrap();
        let suffix = format!(
            "{}-{}",
            std::process::id(),
            root.path().file_name().unwrap().to_str().unwrap()
        )
        .to_lowercase();
        let protocol = format!("nyanpasu-e2e-test-only-{suffix}");
        let mut fixture = Self {
            name: format!("Nyanpasu E2E Test Only {suffix}"),
            identifier: format!("invalid.nyanpasu.e2e.{suffix}"),
            binary: format!("{protocol}.exe"),
            protocol,
            install: root.path().join("installed with spaces"),
            data: vec![],
            stub: stub.into(),
            root,
        };
        for token in ["AppData", "LocalAppData"] {
            fixture.data.push(
                KnownFolders
                    .resolve(&format!("{{{token}}}/{}", fixture.protocol))
                    .unwrap(),
            );
        }
        fixture.assert_safe();
        assert!(fixture.key().is_none(), "random identity already installed");
        for location in ShortcutLocation::iter() {
            assert!(
                fixture.link(location).is_none(),
                "random shortcut already exists"
            );
        }
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut config: Json =
            serde_json::from_str(include_str!("../fixtures/tauri.conf.json")).unwrap();
        config["productName"] = json!(fixture.name);
        config["identifier"] = json!(fixture.identifier);
        config["mainBinaryName"] = json!(fixture.binary.trim_end_matches(".exe"));
        write(
            fixture.path("tauri.conf.json"),
            serde_json::to_vec_pretty(&config).unwrap(),
        );
        let options = include_str!("../fixtures/installer.toml")
            .replace("nyanpasu-e2e-test-only", &fixture.protocol)
            .replace("Nyanpasu E2E Test Only", &fixture.name);
        write(fixture.path("installer.toml"), options);
        fs::copy(fake_app, fixture.path(&fixture.binary)).unwrap();
        write(
            fixture.path(&format!("sidecar/nyanpasu-e2e-helper-{TARGET}.exe")),
            include_bytes!("../fixtures/sidecar/helper.txt"),
        );
        write(
            fixture.path("resources/sub/settings.txt"),
            fs::read(base.join("resources/sub/settings.txt")).unwrap(),
        );
        write(
            fixture.path("license.txt"),
            include_bytes!("../fixtures/license.txt"),
        );
        write(
            fixture.path("WebView2/test-runtime.txt"),
            b"Fixed runtime placeholder; never executed",
        );
        fs::copy(fake_app, fixture.path("WebView2/msedgewebview2.exe")).unwrap();
        write(fixture.path("test.ico"), icon());
        fs::create_dir_all(fixture.path("temp")).unwrap();
        fixture
    }
    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }
    pub fn uninstall_key(&self) -> String {
        format!(
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}",
            self.name
        )
    }
    pub fn product_key(&self) -> String {
        format!(r"Software\Nyanpasu E2E Tests\{}", self.name)
    }
    pub fn protocol_key(&self) -> String {
        format!(r"Software\Classes\{}", self.protocol)
    }
    fn assert_safe(&self) {
        assert!(self.name.starts_with("Nyanpasu E2E Test Only "));
        assert!(self.identifier.starts_with("invalid.nyanpasu.e2e."));
        assert!(
            self.binary.starts_with("nyanpasu-e2e-test-only-") && self.binary.ends_with(".exe")
        );
        assert!(self.protocol.starts_with("nyanpasu-e2e-test-only-"));
        assert!(self.install.starts_with(self.root.path()));
    }
    pub fn pack(&self, version: &str, allow_downgrades: bool) -> PackOutput {
        self.assert_safe();
        write(
            self.path("override.json"),
            serde_json::to_vec(&json!({
                "version": version, "bundle": {"windows": {"allowDowngrades": allow_downgrades}}
            }))
            .unwrap(),
        );
        pack(&PackArgs {
            tauri_config: Some(self.path("tauri.conf.json")),
            config: vec![self.path("override.json")],
            installer_config: self.path("installer.toml"),
            target: TARGET.into(),
            app_dir: self.root.path().into(),
            stub: self.stub.clone(),
            webview2: WebView2Source::Fixed(None),
            vc_redist: nyanpasu_bundler::pack::VcRedistSource::Download,
            webview2_bootstrapper: None,
            out: self.path("out"),
            sign_command: None,
            updater_zip: false,
        })
        .unwrap()
    }
    pub fn spawn(&self, executable: &Path, raw: &str) -> Running {
        self.assert_safe();
        assert!(
            executable.starts_with(self.root.path()),
            "host only executes this test's packed files"
        );
        // Check the artifact itself, not only the fixture's label/path. Even a
        // mistaken Sandbox-artifact argument must fail before creating a process.
        let image = fs::read(executable).unwrap();
        let locator = nyanpasu_installer_format::Placeholder::read(&image).unwrap();
        let record = if locator.payload_len == 0 {
            assert_eq!(executable, self.install.join("uninstall.exe"));
            nyanpasu_installer_format::InstallRecord::from_json(
                &fs::read(self.install.join("install-manifest.json")).unwrap(),
            )
            .unwrap()
        } else {
            let payload =
                nyanpasu_installer_format::PayloadReader::new(locator.payload(&image).unwrap())
                    .unwrap();
            assert_eq!(
                payload.manifest().install_mode,
                nyanpasu_installer_format::InstallMode::CurrentUser
            );
            nyanpasu_installer_format::InstallRecord::from_manifest(
                payload.manifest(),
                Scope::CurrentUser,
                &self.install,
            )
            .unwrap()
        };
        assert_eq!(record.product_name, self.name);
        assert_eq!(record.identifier, self.identifier);
        assert_eq!(record.main_binary_name, self.binary);
        assert_eq!(record.scope, Scope::CurrentUser);
        assert!(record.installer.service.is_none());
        assert!(
            record.installer.system_proxy.servers.is_empty()
                && record.installer.system_proxy.pac_url_prefixes.is_empty()
        );
        assert!(
            record
                .installer
                .processes
                .graceful
                .iter()
                .all(|name| name.starts_with("nyanpasu-e2e-"))
        );
        assert_eq!(
            record.installer.app_data.dir_pointer.as_ref().unwrap().key,
            self.pointer_key()
        );
        assert!(
            record
                .installer
                .processes
                .names
                .iter()
                .all(|name| name.starts_with("nyanpasu-e2e-"))
        );
        assert_eq!(
            record.installer.integrations.run_value.as_deref(),
            Some(self.name.as_str())
        );
        assert_eq!(
            record.installer.integrations.protocols.as_slice(),
            std::slice::from_ref(&self.protocol)
        );
        assert_eq!(
            record.installer.app_data.dirs,
            [
                format!("{{AppData}}/{}", self.protocol),
                format!("{{LocalAppData}}/{}", self.protocol)
            ]
        );
        let args = nyanpasu_installer_core::cli::Args::parse(raw).unwrap();
        assert_ne!(args.scope, Some(Scope::AllUsers));
        assert!(args.elevated.is_none() && args.uninstall_from.is_none());
        if let Some(directory) = args.directory {
            assert_eq!(directory, self.install);
        }
        Running(
            Command::new(executable)
                .raw_arg(raw)
                .env("TEMP", self.path("temp"))
                .env("TMP", self.path("temp"))
                .current_dir(self.root.path())
                .creation_flags(0x08000000)
                .spawn()
                .unwrap(),
        )
    }
    pub fn run(&self, executable: &Path, raw: &str) -> ExitStatus {
        let status = self.spawn(executable, raw).wait();
        if !status.success() {
            eprintln!(
                "Installer exited {status}: {}",
                fs::read_to_string(self.path(&format!("temp/{}-installer.log", self.name)))
                    .unwrap_or_default()
            );
        }
        status
    }
    pub fn install(&self, setup: &Path) {
        assert!(
            self.run(
                setup,
                &format!("/S /CurrentUser /D={}", self.install.display())
            )
            .success()
        );
    }
    pub fn key(&self) -> Option<Key> {
        WindowsRegistry
            .read_key(Hive::CurrentUser, &self.uninstall_key())
            .unwrap()
    }
    pub fn link(
        &self,
        location: ShortcutLocation,
    ) -> Option<nyanpasu_installer_core::integration::Shortcut> {
        WindowsShell::default()
            .read_shortcut(Scope::CurrentUser, location, &self.name)
            .unwrap()
    }
    pub fn pointer_key(&self) -> String {
        format!(r"Software\{}", self.protocol)
    }
    pub fn has_approved_value(&self) -> bool {
        Command::new("reg.exe")
            .args(["query", &format!(r"HKCU\{APPROVED_KEY}"), "/v", &self.name])
            .output()
            .unwrap()
            .status
            .success()
    }
    pub fn seed_integrations(&self) {
        self.assert_safe();
        // Set only our value: never read/replace the shared Run key or its other values.
        assert!(
            Command::new("reg.exe")
                .args([
                    "add",
                    &format!(r"HKCU\{RUN_KEY}"),
                    "/v",
                    &self.name,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &format!("\"{}\"", self.install.join(&self.binary).display()),
                    "/f"
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("reg.exe")
                .args([
                    "add",
                    &format!(r"HKCU\{APPROVED_KEY}"),
                    "/v",
                    &self.name,
                    "/t",
                    "REG_BINARY",
                    "/d",
                    "020000000000000000000000",
                    "/f"
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        WindowsRegistry
            .write_key(
                Hive::CurrentUser,
                &self.protocol_key(),
                Some(&Key::from([
                    ("".into(), Value::String("URL:test-only protocol".into())),
                    ("URL Protocol".into(), Value::String(String::new())),
                ])),
            )
            .unwrap();
        WindowsRegistry
            .write_key(
                Hive::CurrentUser,
                &format!(r"{}\shell\open\command", self.protocol_key()),
                Some(&Key::from([(
                    "".into(),
                    Value::String(format!(
                        "\"{}\" \"%1\"",
                        self.install.join(&self.binary).display()
                    )),
                )])),
            )
            .unwrap();
    }
    pub fn has_run_value(&self) -> bool {
        Command::new("reg.exe")
            .args(["query", &format!(r"HKCU\{RUN_KEY}"), "/v", &self.name])
            .output()
            .unwrap()
            .status
            .success()
    }
    pub fn uninstall(&self, delete_data: bool) {
        assert!(
            self.run(
                &self.install.join("uninstall.exe"),
                if delete_data {
                    "/S /DELETEAPPDATA"
                } else {
                    "/S"
                }
            )
            .success()
        );
        wait_until("uninstall child and temporary self-copy cleanup", || {
            self.key().is_none()
                && self.copies_gone()
                && !self.install.join("install-manifest.json").exists()
        });
    }
    fn copies_gone(&self) -> bool {
        fs::read_dir(self.path("temp")).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("nyanpasu-uninstall-")
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.assert_safe();
        // A bare uninstaller hands off asynchronously. Let that exact test's copies finish first.
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.path("temp").exists() && !self.copies_gone() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        for path in [
            self.uninstall_key(),
            self.product_key(),
            self.protocol_key(),
            self.pointer_key(),
        ] {
            if let Err(error) = WindowsRegistry.remove_tree(Hive::CurrentUser, &path) {
                eprintln!("cleanup {path}: {error}");
            }
        }
        let _ = WindowsRegistry.remove_value(Hive::CurrentUser, RUN_KEY, &self.name);
        let _ = WindowsRegistry.remove_value(Hive::CurrentUser, APPROVED_KEY, &self.name);
        for location in ShortcutLocation::iter() {
            let _ = WindowsShell::default().write_shortcut(
                Scope::CurrentUser,
                location,
                &self.name,
                None,
            );
        }
        for path in &self.data {
            let _ = fs::remove_dir_all(path);
        }
        let _ = fs::remove_file(std::env::temp_dir().join(format!("{}-installer.log", self.name)));
    }
}

fn icon() -> Vec<u8> {
    let mut bytes = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
    bytes.extend(48u32.to_le_bytes());
    bytes.extend(22u32.to_le_bytes());
    for value in [40u32, 1, 2] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(32u16.to_le_bytes());
    for value in [0u32, 4, 0, 0, 0, 0] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend([30, 150, 220, 255]);
    bytes.extend([0; 4]);
    bytes
}

pub fn prepare_sandbox() {
    let destination = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace().join("target/e2e-sandbox/input"));
    fs::create_dir_all(&destination).unwrap();
    let destination = destination.canonicalize().unwrap();
    let executable = std::env::current_exe().unwrap();
    let fake = executable.with_file_name("nyanpasu-e2e-fake-app.exe");
    assert!(
        fake.exists(),
        "first cargo build -p nyanpasu-installer-e2e --bins"
    );
    let case = Fixture::new(&build_stub(), &fake);

    // Per-machine fixture retains the unique test identity and disables services.
    let mut test_config: Json =
        serde_json::from_slice(&fs::read(case.path("tauri.conf.json")).unwrap()).unwrap();
    test_config["bundle"]["windows"]["nsis"]["installMode"] = json!("both");
    write(
        case.path("tauri.conf.json"),
        serde_json::to_vec_pretty(&test_config).unwrap(),
    );
    let test = case.pack("2.0.0", true);
    fs::copy(test.setup, destination.join("test-machine-setup.exe")).unwrap();
    write(
        destination.join("test-product.json"),
        serde_json::to_vec_pretty(&json!({
            "productName": case.name, "binary": case.binary
        }))
        .unwrap(),
    );

    // Copy of the real application's Tauri config, with fixture files and safe
    // plugin options. This branch PACKS ONLY and has no host launch operation.
    write(
        case.path("clash-tauri.conf.json"),
        include_bytes!("../fixtures/clash-tauri.conf.json"),
    );
    let real: Json =
        serde_json::from_str(include_str!("../fixtures/clash-tauri.conf.json")).unwrap();
    assert_eq!(real["productName"], "Clash Nyanpasu");
    assert_eq!(real["identifier"], "moe.elaina.clash.nyanpasu");
    fs::copy(&fake, case.path("Clash Nyanpasu.exe")).unwrap();
    for sidecar in real["bundle"]["externalBin"].as_array().unwrap() {
        write(
            case.path(&format!("{}-{TARGET}.exe", sidecar.as_str().unwrap())),
            b"Sandbox fake sidecar; never executed",
        );
    }
    // Stretch the actual extraction sufficiently to observe the Progress screen.
    write(
        case.path("resources/progress-window.bin"),
        vec![0x5a; 128 * 1024 * 1024],
    );
    write(
        case.path("sandbox-override.json"),
        serde_json::to_vec(&json!({
            "bundle": {"icon": ["test.ico"], "licenseFile": "license.txt",
            "windows": {"nsis": {"installMode": "both", "installerIcon": "test.ico"},
                    "webviewInstallMode": {"type":"fixedRuntime", "path":"WebView2"}}}
        }))
        .unwrap(),
    );
    let package = pack(&PackArgs {
        tauri_config: Some(case.path("clash-tauri.conf.json")),
        config: vec![case.path("sandbox-override.json")],
        installer_config: case.path("installer.toml"),
        target: TARGET.into(),
        app_dir: case.root.path().into(),
        stub: case.stub.clone(),
        webview2: WebView2Source::Fixed(None),
        vc_redist: nyanpasu_bundler::pack::VcRedistSource::Download,
        webview2_bootstrapper: None,
        out: case.path("sandbox-real"),
        sign_command: None,
        updater_zip: false,
    })
    .unwrap();
    fs::copy(
        package.setup,
        destination.join("SANDBOX-ONLY-real-setup.exe"),
    )
    .unwrap();
    fs::copy(
        executable.with_file_name("webview-probe.exe"),
        destination.join("webview-probe.exe"),
    )
    .unwrap();
    write(
        destination.join("SANDBOX-ONLY.txt"),
        b"Real identity fixture: NEVER execute these installers on the host. Use sandbox/run.py.",
    );
    println!(
        "Packed Sandbox inputs without execution: {}",
        destination.display()
    );
}
