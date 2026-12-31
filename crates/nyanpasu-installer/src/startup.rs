use nyanpasu_installer_core::{
    Scope, Session,
    cli::UiMode,
    detect::{self, Registry, Value},
    engine::{Engine, Phase, repair},
    events::{Event, Events},
    model::{Manifest, UninstallSpec},
    payload::{Auxiliary, AuxiliaryReader, NoPayload, StreamPayload},
    plugins::builtins,
    session::{MonotonicClock, Ports},
    transaction::{Fs, Payload},
    windows::{
        FileLog, KnownFolders, WindowsCommands, WindowsElevation, WindowsEnvironment, WindowsFs,
        WindowsProcesses, WindowsRegistry, WindowsShell, WindowsVcRuntime, WindowsWebView,
        wait_for_pid,
    },
    wizard::{Wizard, Workflow},
};
use nyanpasu_installer_format::{EntryKind, InstallRecord};
use snafu::{ResultExt, Snafu};
use std::{io, path::PathBuf, time::Duration};
use strum::IntoEnumIterator;

use crate::{command_line, image::Image, self_copy};

#[derive(Debug, Snafu)]
pub(crate) enum Error {
    #[snafu(display("Cannot execute internal system task"))]
    Task { source: io::Error },
    #[snafu(display("Cannot obtain the executable path"))]
    Executable { source: io::Error },
    #[snafu(display("Cannot decode the Windows command line"))]
    CommandLine { source: std::string::FromUtf16Error },
    #[snafu(display("Invalid installer arguments"))]
    Arguments {
        source: nyanpasu_installer_core::cli::Error,
    },
    #[snafu(display("Cannot load installer image"))]
    Image { source: crate::image::Error },
    #[snafu(display("Cannot read payload header"))]
    Payload {
        source: nyanpasu_installer_format::payload::Error,
    },
    #[snafu(display("Invalid product metadata"))]
    Model {
        source: nyanpasu_installer_core::model::Error,
    },
    #[snafu(display("Cannot relaunch uninstaller"))]
    SelfCopy { source: self_copy::Error },
    #[snafu(display("Cannot wait for installed uninstaller process {pid}"))]
    WaitParent { pid: u32, source: io::Error },
    #[snafu(display("Installed uninstaller process {pid} did not exit"))]
    ParentTimeout { pid: u32 },
    #[snafu(display("Executable has no parent directory: {}", path.display()))]
    Directory { path: PathBuf },
    #[snafu(display("Cannot resolve installation defaults"))]
    Defaults { source: io::Error },
    #[snafu(display("Cannot detect installation in {scope:?}"))]
    Detect { scope: Scope, source: detect::Error },
    #[snafu(display("Cannot read verified license text"))]
    License { source: io::Error },
    #[snafu(display("License is not UTF-8"))]
    LicenseEncoding { source: std::string::FromUtf8Error },
    #[snafu(display("Cannot initialize installer policy"))]
    Wizard {
        source: nyanpasu_installer_core::wizard::Error,
    },
    #[snafu(display("Cannot create installer session"))]
    Session {
        source: nyanpasu_installer_core::session::Error,
    },
    #[snafu(display("Cannot run installer frontend"))]
    Frontend {
        source: nyanpasu_installer_slint::Error,
    },
}

#[derive(Default)]
struct InitialEvents(Vec<Event>);
impl Events for InitialEvents {
    fn emit(&mut self, event: Event) {
        self.0.push(event);
    }
    fn cancelled(&self) -> bool {
        false
    }
}
struct NoAuxiliary;
impl Auxiliary for NoAuxiliary {
    fn read(&mut self, _: EntryKind) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

pub(crate) fn run() -> Result<i32, Error> {
    let raw = unsafe { windows::Win32::System::Environment::GetCommandLineW().to_string() }
        .context(CommandLineSnafu)?;
    let raw = command_line::arguments(&raw);
    if let Some(code) = nyanpasu_installer_core::windows::hidden_task(raw).context(TaskSnafu)? {
        return Ok(code);
    }
    let engine = Engine::new(builtins());
    let args = engine.parse(raw).context(ArgumentsSnafu)?;
    if args.ui == UiMode::Silent {
        nyanpasu_installer_core::windows::attach_console();
    }
    let executable = std::env::current_exe().context(ExecutableSnafu)?;
    let image = Image::open(&executable).context(ImageSnafu)?;
    let mut initial = InitialEvents::default();
    let mut registry = WindowsRegistry;
    let manifest;
    let existing;
    let workflow;
    let payload: Box<dyn Payload>;
    let auxiliary: Box<dyn Auxiliary>;
    let vc_auxiliary: Box<dyn Auxiliary>;
    let license_text;
    if image.has_payload() {
        let reader = image.reader().context(PayloadSnafu)?;
        manifest = Manifest::try_from(reader.manifest()).context(ModelSnafu)?;
        let auxiliary_image = image.clone();
        let factory = move || auxiliary_image.reader().map_err(io::Error::other);
        license_text = if manifest.has_license {
            AuxiliaryReader(factory.clone())
                .read(EntryKind::License)
                .context(LicenseSnafu)?
                .map(String::from_utf8)
                .transpose()
                .context(LicenseEncodingSnafu)?
        } else {
            None
        };
        vc_auxiliary = Box::new(AuxiliaryReader(factory.clone()));
        auxiliary = Box::new(AuxiliaryReader(factory));
        let uninstaller = reader.manifest().uninstaller;
        let mut stream = StreamPayload::new(reader);
        if let Some(uninstaller) = uninstaller {
            // The setup's own head, signed as the bundler signed it.
            let head = image.clone();
            stream = stream.with_uninstaller(move |output| {
                let bytes =
                    nyanpasu_installer_format::uninstaller::rebuild(head.bytes(), &uninstaller)
                        .map_err(io::Error::other)?;
                output.write_all(&bytes)
            });
        }
        payload = Box::new(stream);
        let requested = args.elevated.as_ref().map(|c| c.scope).or(args.scope);
        if let Err(source) = detect::reject_msi(&mut registry, &manifest.product) {
            if args.ui == UiMode::Interactive {
                use windows::{
                    Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
                    core::HSTRING,
                };
                unsafe {
                    MessageBoxW(
                        None,
                        &HSTRING::from(source.to_string()),
                        &HSTRING::from(&manifest.product.name),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
            return Err(Error::Defaults { source });
        }
        // Read only until scope and instance have been selected. A crash during
        // first registration can leave a journal without a visible ARP entry.
        let mut pending = vec![];
        for scope in Scope::iter()
            .filter(|&s| manifest.install_mode.allows(s) && requested.is_none_or(|q| s == q))
        {
            if let Some(dir) = nyanpasu_installer_core::integration::pending_directory(
                &manifest.product,
                scope,
                &mut registry,
            )
            .context(DefaultsSnafu)?
            {
                pending.push((scope, dir));
            }
        }
        let specified = args
            .elevated
            .as_ref()
            .map(|c| c.directory.as_path())
            .or(args.directory.as_deref());
        if pending.len() == 1 {
            let (scope, root) = &pending[0];
            let selected = specified.is_some_and(|dir| {
                WindowsFs::default()
                    .same_directory(root, dir)
                    .unwrap_or(false)
            }) || (specified.is_none()
                && (requested.is_some()
                    || !Scope::iter().any(|s| {
                        s != *scope
                            && registry
                                .read_key(s.into(), &detect::uninstall_key(&manifest.product))
                                .map_or(true, |k| k.is_some())
                    })));
            if selected {
                if let Some(exit) = elevate_pending(
                    *scope,
                    nyanpasu_installer_core::windows::is_elevated(),
                    args.elevated.is_some(),
                    raw,
                    &mut WindowsElevation,
                )
                .context(DefaultsSnafu)?
                {
                    return Ok(exit);
                }
                recover(&manifest.product, *scope, root, &mut registry, &mut initial)
                    .context(DefaultsSnafu)?;
            }
        }
        let detected = detect::detect(
            &mut registry,
            &mut WindowsFs::default(),
            &manifest.product,
            &mut initial,
        );
        let mut candidates = vec![];
        let mut excluded = vec![];
        let mut failure = None;
        for (scope, result) in detected {
            match result {
                Ok(Some(install))
                    if manifest.install_mode.allows(scope)
                        && requested.is_none_or(|s| s == scope) =>
                {
                    candidates.push(install)
                }
                Ok(Some(other)) => excluded.push(other.directory),
                Ok(None) => {}
                Err(source) => {
                    initial.emit(Event::Warning {
                        phase: Phase::Init,
                        plugin: "Detection",
                        technical: format!("{scope:?}: {}", snafu::Report::from_error(&source)),
                    });
                    if requested.is_none_or(|s| s == scope) && manifest.install_mode.allows(scope) {
                        failure = Some(Error::Detect { scope, source });
                    }
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if candidates.is_empty() && !excluded.is_empty() {
            return Err(Error::Defaults {
                source: io::Error::other("existing installation belongs to another scope"),
            });
        }
        let parent = args
            .update
            .then(|| nyanpasu_installer_core::windows::parent_image().ok())
            .flatten();
        let hint = args
            .elevated
            .as_ref()
            .map(|c| c.directory.as_path())
            .or(args.directory.as_deref())
            .or_else(|| {
                let image = parent.as_ref()?;
                let file = image.file_name()?.to_str()?;
                (candidates.len() > 1
                    || candidates
                        .iter()
                        .any(|e| e.main_binary.eq_ignore_ascii_case(file)))
                .then(|| image.parent())
                .flatten()
            });
        let hint = if candidates.is_empty() && !args.update {
            None
        } else {
            hint
        };
        let selected =
            detect::select_instance(&mut WindowsFs::default(), candidates, args.update, hint)
                .context(DefaultsSnafu)?;
        existing = if let Some(old) = selected {
            let scope = old.scope;
            if recover(
                &manifest.product,
                scope,
                &old.directory,
                &mut registry,
                &mut initial,
            )
            .context(DefaultsSnafu)?
            {
                let refreshed = detect::detect_scope(
                    &mut registry,
                    &mut WindowsFs::default(),
                    &manifest.product,
                    scope,
                    &mut initial,
                )
                .context(DetectSnafu { scope })?;
                detect::select_instance(
                    &mut WindowsFs::default(),
                    refreshed.into_iter().collect(),
                    args.update,
                    Some(&old.directory),
                )
                .context(DefaultsSnafu)?
            } else {
                Some(old)
            }
        } else {
            None
        };
        if let Some(old) = &existing {
            let fixed = match &old.kind {
                nyanpasu_installer_core::model::InstallKind::Recorded(record) => {
                    record.fixed_webview
                }
                _ => None,
            };
            let fixed = match fixed {
                Some(fixed) => fixed,
                None => legacy_fixed(&old.directory.join("WebView2")).context(DefaultsSnafu)?,
            };
            if fixed
                != (manifest.plugins.webview == nyanpasu_installer_core::model::WebViewMode::Fixed)
            {
                return Err(Error::Defaults {
                    source: io::Error::other(
                        "existing installation has a different WebView2 variant",
                    ),
                });
            }
        }
        workflow = Workflow::Setup;
    } else {
        drop(image);
        let original = args.uninstall_from.clone().unwrap_or(
            executable
                .parent()
                .ok_or_else(|| Error::Directory {
                    path: executable.clone(),
                })?
                .to_path_buf(),
        );
        if args.uninstall_from.is_none() {
            self_copy::relaunch(&executable, &original, raw).context(SelfCopySnafu)?;
            return Ok(0);
        }
        if args.elevated.is_none()
            && let Some(pid) = std::env::var("NYANPASU_UNINSTALL_PARENT")
                .ok()
                .and_then(|s| s.parse().ok())
            && !wait_for_pid(pid, Duration::from_secs(30)).context(WaitParentSnafu { pid })?
        {
            return Err(Error::ParentTimeout { pid });
        }
        let (original, spec) =
            uninstall_startup(&original, &mut registry, &mut initial).context(DefaultsSnafu)?;
        // Keep uninstall_from as the actual entry directory through UAC.
        // Only the verified installation root belongs in Choices.
        if let Some(choices) = &args.elevated
            && (!WindowsFs::default()
                .same_directory(&choices.directory, &original)
                .context(DefaultsSnafu)?
                || choices.scope != spec.scope)
        {
            return Err(Error::Defaults {
                source: io::Error::other("uninstall continuation identity mismatch"),
            });
        }
        manifest = spec.manifest();
        existing = Some(spec.existing(original));
        workflow = Workflow::Uninstall;
        payload = Box::new(NoPayload);
        auxiliary = Box::new(NoAuxiliary);
        vc_auxiliary = Box::new(NoAuxiliary);
        license_text = None;
    }
    let mut defaults = KnownFolders
        .defaults(&manifest.product.name)
        .context(DefaultsSnafu)?;
    defaults.language = nyanpasu_installer_slint::system_language().into();
    if workflow == Workflow::Uninstall {
        match registry.read_key(
            existing.as_ref().unwrap().scope.into(),
            &detect::product_key(&manifest.product),
        ) {
            Ok(Some(key)) => {
                if let Some(Value::String(language)) = detect::field(&key, "Installer Language") {
                    defaults.language = language.clone();
                }
            }
            Ok(None) => {}
            Err(error) => initial.emit(Event::Warning {
                phase: Phase::Init,
                plugin: "Language",
                technical: error.to_string(),
            }),
        }
    }
    let mode = args.ui;
    let mut wizard =
        Wizard::new(args, existing, manifest, defaults, workflow).context(WizardSnafu)?;
    wizard
        .probe_options(&engine, &mut registry, &mut WindowsShell::default())
        .context(DefaultsSnafu)?;
    let ports = Ports {
        initial_events: initial.0,
        license_text,
        fs: Box::new(WindowsFs::default()),
        registry: Box::new(registry),
        shell: Box::new(WindowsShell::default()),
        processes: Box::new(WindowsProcesses::default()),
        commands: Box::new(WindowsCommands),
        folders: Box::new(KnownFolders),
        webview: Box::new(WindowsWebView::new(auxiliary)),
        vc_runtime: Box::new(WindowsVcRuntime::new(vc_auxiliary)),
        payload,
        elevation: Box::new(WindowsElevation),
    };
    let client = Session::spawn(
        wizard,
        ports,
        engine,
        Box::new(WindowsEnvironment),
        Box::new(FileLog::default()),
        Box::new(MonotonicClock::default()),
    )
    .context(SessionSnafu)?;
    if mode == UiMode::Silent {
        Ok(nyanpasu_installer_core::run_headless(&client))
    } else {
        nyanpasu_installer_slint::run(client, mode).context(FrontendSnafu)
    }
}

/// A partially registered first installation has no usable ARP snapshot yet.
/// Re-enter startup with the original switches before reading required fields.
fn elevate_pending(
    scope: Scope,
    elevated: bool,
    continuation: bool,
    raw: &str,
    broker: &mut dyn nyanpasu_installer_core::session::Elevation,
) -> io::Result<Option<i32>> {
    if scope != Scope::AllUsers || elevated {
        return Ok(None);
    }
    if continuation {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "recovery requires an elevated process",
        ));
    }
    broker.relaunch(raw).map(Some)
}

fn legacy_fixed(dir: &std::path::Path) -> io::Result<bool> {
    if !dir.try_exists()? {
        return Ok(false);
    }
    if nyanpasu_installer_format::fixed_runtime(dir, std::env::consts::ARCH)? {
        return Ok(true);
    }
    if std::fs::read_dir(dir)?.next().is_none() {
        return Ok(false);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Fixed WebView2 is incomplete or incompatible. Repair it before updating.",
    ))
}

fn recover(
    product: &nyanpasu_installer_core::model::Product,
    scope: Scope,
    root: &std::path::Path,
    r: &mut dyn Registry,
    events: &mut InitialEvents,
) -> io::Result<bool> {
    if scope == Scope::AllUsers && !nyanpasu_installer_core::windows::is_elevated() {
        events.emit(Event::Warning {
            phase: Phase::Init,
            plugin: "DeferredRecovery",
            technical: "AllUsers recovery requires elevation".into(),
        });
        return Ok(false);
    }
    nyanpasu_installer_core::integration::recover_selected(
        product,
        scope,
        root,
        r,
        &mut WindowsShell::default(),
        &mut WindowsFs::default(),
        events,
    )?;
    Ok(true)
}

fn uninstall_startup(
    origin: &std::path::Path,
    registry: &mut dyn Registry,
    events: &mut InitialEvents,
) -> io::Result<(PathBuf, UninstallSpec)> {
    use nyanpasu_installer_core::transaction::{RECORD_NAME, TXN_PREFIX};
    let normalized = WindowsFs::default().normalize(origin)?;
    let origin = normalized.as_path();
    let repair_entry = origin.file_name().is_some_and(|n| n == repair::DIR);
    let root = if repair_entry {
        origin
            .parent()
            .ok_or_else(|| io::Error::other("missing repair root"))?
    } else {
        origin
    };
    let mut fs = WindowsFs::default();
    let read = |path: PathBuf| -> io::Result<UninstallSpec> {
        let bytes = WindowsFs::default()
            .read_file(&path)?
            .ok_or(io::ErrorKind::NotFound)?;
        let record = InstallRecord::from_json(&bytes).map_err(io::Error::other)?;
        if !record.matches_directory(root) {
            return Err(io::Error::other("record instance directory mismatch"));
        }
        UninstallSpec::try_from(record).map_err(io::Error::other)
    };
    let record = root.join(RECORD_NAME);
    let repair = root.join(repair::RECORD);
    let bootstrap = if repair_entry {
        read(repair.clone())?
    } else {
        match read(record.clone()) {
            Ok(spec) => spec,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut backups = fs
                    .children(root)?
                    .into_iter()
                    .filter(|p| {
                        p.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with(TXN_PREFIX))
                            && !p.join("committed").exists()
                    })
                    .map(|p| p.join("backup").join(RECORD_NAME))
                    .filter(|p| p.is_file());
                let backup = backups.next().unwrap_or(repair.clone());
                if backups.next().is_some() {
                    return Err(io::Error::other("ambiguous backup inventory"));
                }
                read(backup)?
            }
            Err(e) => return Err(e),
        }
    };
    let _guard = registry.product_guard(&bootstrap.product.identifier)?;
    let recovered = recover(&bootstrap.product, bootstrap.scope, root, registry, events)?;
    let key = registry.read_key(
        bootstrap.scope.into(),
        &detect::uninstall_key(&bootstrap.product),
    )?;
    if let Some(location) = key
        .as_ref()
        .and_then(|k| detect::string(k, "InstallLocation"))
        && !fs.same_directory(root, std::path::Path::new(location.trim_matches('"')))?
    {
        return Err(io::Error::other("registered uninstall directory mismatch"));
    }
    let pending = key
        .as_ref()
        .and_then(|k| detect::field(k, "PendingCleanup"))
        .is_some();
    let retired = repair_entry
        && key.is_none()
        && repair::retired_entry(
            &mut fs,
            root,
            &bootstrap.product.identifier,
            bootstrap.scope,
        )?;
    if repair_entry && !pending && !retired {
        return Err(io::Error::other("no matching uninstall repair"));
    }
    let spec = if recovered {
        read(if pending || retired { repair } else { record })?
    } else {
        bootstrap.clone()
    };
    if spec.scope != bootstrap.scope
        || spec.product.identifier != bootstrap.product.identifier
        || spec.product.name != bootstrap.product.name
        || spec.product.manufacturer != bootstrap.product.manufacturer
    {
        return Err(io::Error::other("recovered product mismatch"));
    }
    Ok((root.into(), spec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use detect::{Hive, Key};
    use nyanpasu_installer_core::transaction::{RECORD_NAME, TXN_PREFIX};
    use std::fs;
    struct FakeRegistry(Option<Key>);
    impl Registry for FakeRegistry {
        fn read_key(&mut self, _: Hive, path: &str) -> io::Result<Option<Key>> {
            Ok(if path.contains("Uninstall\\") {
                self.0.clone()
            } else {
                None
            })
        }
        fn write_key(&mut self, _: Hive, _: &str, _: Option<&Key>) -> io::Result<()> {
            unreachable!()
        }
        fn remove_value(&mut self, _: Hive, _: &str, _: &str) -> io::Result<()> {
            unreachable!()
        }
        fn remove_tree(&mut self, _: Hive, _: &str) -> io::Result<()> {
            unreachable!()
        }
    }
    fn inventory(root: &std::path::Path, name: &str) -> Vec<u8> {
        InstallRecord {
            format_version: 3,
            product_name: "Startup Fixture".into(),
            product_version: "1.0.0".into(),
            manufacturer: "Fixture".into(),
            identifier: "invalid.fixture".into(),
            scope: Scope::CurrentUser,
            main_binary_name: name.into(),
            installer: Default::default(),
            installed_paths: vec![name.into()],
            hashes: [(name.to_string(), [0; 32])].into(),
            receipts: Default::default(),
            extensions: vec![],
            fixed_webview: Some(false),
            instance: InstallRecord::instance_id("invalid.fixture", Scope::CurrentUser, root),
        }
        .to_json()
        .unwrap()
    }
    #[test]
    fn selected_machine_recovery_relaunches_before_arp_detection() {
        struct Broker(String);
        impl nyanpasu_installer_core::session::Elevation for Broker {
            fn relaunch(&mut self, raw: &str) -> io::Result<i32> {
                self.0 = raw.into();
                Ok(17)
            }
        }
        let mut broker = Broker(String::new());
        let raw = r"/S /ALLUSERS /D=C:\Test Product";
        assert_eq!(
            elevate_pending(Scope::AllUsers, false, false, raw, &mut broker).unwrap(),
            Some(17)
        );
        assert_eq!(broker.0, raw);
        assert!(
            elevate_pending(Scope::AllUsers, true, false, raw, &mut broker)
                .unwrap()
                .is_none()
        );
        assert!(elevate_pending(Scope::AllUsers, false, true, raw, &mut broker).is_err());
        assert!(
            elevate_pending(Scope::CurrentUser, false, false, raw, &mut broker)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn distinguish_missing_empty_and_broken_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("WebView2");
        assert!(!legacy_fixed(&runtime).unwrap());
        fs::create_dir(&runtime).unwrap();
        assert!(!legacy_fixed(&runtime).unwrap());
        fs::write(runtime.join("file.dll"), b"residue").unwrap();
        assert!(legacy_fixed(&runtime).is_err());
        fs::write(runtime.join("msedgewebview2.exe"), b"truncated").unwrap();
        assert!(legacy_fixed(&runtime).is_err());
    }
    #[test]
    fn bare_startup_recovers_then_reloads_renamed_inventory() {
        for placed in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let root = &WindowsFs::default().normalize(dir.path()).unwrap();
            let work = root.join(format!("{TXN_PREFIX}fixture"));
            fs::create_dir_all(work.join("backup")).unwrap();
            fs::write(
                work.join("backup").join(RECORD_NAME),
                inventory(root, "old.exe"),
            )
            .unwrap();
            fs::write(
                work.join("journal.json"),
                serde_json::to_vec(
                    &serde_json::json!({"original":[RECORD_NAME],"incoming":[RECORD_NAME]}),
                )
                .unwrap(),
            )
            .unwrap();
            if placed {
                fs::write(root.join(RECORD_NAME), inventory(root, "new.exe")).unwrap()
            }
            let (_, spec) =
                uninstall_startup(root, &mut FakeRegistry(None), &mut InitialEvents::default())
                    .unwrap();
            assert_eq!(spec.product.main_binary, "old.exe");
            assert!(!work.exists());
        }
    }
    #[test]
    fn repair_entry_survives_missing_final_inventory() {
        let dir = tempfile::tempdir().unwrap();
        let root = &WindowsFs::default().normalize(dir.path()).unwrap();
        let entry = root.join(repair::DIR);
        fs::create_dir(&entry).unwrap();
        fs::write(root.join(repair::RECORD), inventory(root, "old.exe")).unwrap();
        let mut r = FakeRegistry(Some(
            [(
                "PendingCleanup".into(),
                Value::Raw {
                    kind: 3,
                    bytes: vec![],
                },
            )]
            .into(),
        ));
        let (selected, spec) =
            uninstall_startup(&entry, &mut r, &mut InitialEvents::default()).unwrap();
        assert_eq!(selected, *root);
        assert_eq!(spec.product.main_binary, "old.exe");
        fs::write(root.join(RECORD_NAME), b"corrupt").unwrap();
        let engine = Engine::new(builtins());
        let args = engine
            .parse(&format!(
                r#"--nyanpasu-uninstall-from "{}""#,
                entry.display()
            ))
            .unwrap();
        let defaults = nyanpasu_installer_core::wizard::Defaults {
            current_user: "ignored".into(),
            all_users: "ignored".into(),
            language: "en".into(),
        };
        let wizard = Wizard::new(
            args.clone(),
            Some(spec.existing(selected)),
            spec.manifest(),
            defaults,
            Workflow::Uninstall,
        )
        .unwrap();
        let elevated = engine
            .parse(&args.elevated_command_line(wizard.choices()).unwrap())
            .unwrap();
        assert_eq!(elevated.elevated.unwrap().directory, *root);
        let origin = elevated.uninstall_from.unwrap();
        assert_eq!(origin, entry);
        assert_eq!(
            uninstall_startup(&origin, &mut r, &mut InitialEvents::default())
                .unwrap()
                .0,
            *root
        );
        fs::write(root.join(repair::RECORD), inventory(&entry, "other.exe")).unwrap();
        assert!(uninstall_startup(&entry, &mut r, &mut InitialEvents::default()).is_err());
    }
}
