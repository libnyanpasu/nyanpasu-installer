use nyanpasu_installer_core::{
    Scope, Session,
    cli::{Args, UiMode},
    detect::{self, Registry, Value},
    engine::{Engine, Phase},
    events::{Event, Events},
    model::{Manifest, UninstallSpec},
    payload::{Auxiliary, AuxiliaryReader, NoPayload, StreamPayload},
    plugins::builtins,
    session::{MonotonicClock, Ports},
    transaction::Payload,
    windows::{
        FileLog, KnownFolders, WindowsCommands, WindowsElevation, WindowsEnvironment, WindowsFs,
        WindowsProcesses, WindowsRegistry, WindowsShell, WindowsVcRuntime, WindowsWebView,
        wait_for_pid,
    },
    wizard::{Wizard, Workflow},
};
use nyanpasu_installer_format::{EntryKind, InstallRecord};
use snafu::{ResultExt, Snafu};
use std::{fs, io, path::PathBuf, time::Duration};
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
    #[snafu(display("Cannot load uninstall record {}", path.display()))]
    ReadRecord { path: PathBuf, source: io::Error },
    #[snafu(display("Invalid uninstall record {}", path.display()))]
    Record {
        path: PathBuf,
        source: nyanpasu_installer_format::record::Error,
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
    let args = Args::parse(raw).context(ArgumentsSnafu)?;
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
        for scope in Scope::iter() {
            if requested.is_none_or(|s| s == scope) {
                nyanpasu_installer_core::integration::recover_pending(
                    &manifest.product,
                    scope,
                    &mut registry,
                    &mut WindowsShell::default(),
                    &mut WindowsFs::default(),
                    &mut initial,
                )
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
        existing =
            detect::select_instance(&mut WindowsFs::default(), candidates, args.update, hint)
                .context(DefaultsSnafu)?;
        if let Some(old) = &existing {
            let fixed = match &old.kind {
                nyanpasu_installer_core::model::InstallKind::Recorded(record) => {
                    record.fixed_webview
                }
                _ => None,
            };
            let fixed = match fixed {
                Some(fixed) => fixed,
                None => old
                    .directory
                    .join("WebView2")
                    .try_exists()
                    .context(DefaultsSnafu)?,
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
        let path = original.join(nyanpasu_installer_format::record::INSTALL_RECORD_NAME);
        let bytes = fs::read(&path).context(ReadRecordSnafu { path: &path })?;
        let spec = UninstallSpec::try_from(
            InstallRecord::from_json(&bytes).context(RecordSnafu { path })?,
        )
        .context(ModelSnafu)?;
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
        nyanpasu_installer_core::integration::recover_pending(
            &spec.product,
            spec.scope,
            &mut registry,
            &mut WindowsShell::default(),
            &mut WindowsFs::default(),
            &mut initial,
        )
        .context(DefaultsSnafu)?;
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
            Scope::CurrentUser.into(),
            &detect::product_key(&manifest.product),
        ) {
            Ok(Some(key)) => {
                if let Some(Value::String(language)) = key.get("Installer Language") {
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
        .probe_options(&mut registry, &mut WindowsShell::default())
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
        Engine::new(builtins()),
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
