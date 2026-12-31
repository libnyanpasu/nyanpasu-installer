//! Immutable execution plans, lifecycle dispatch, and transactional orchestration.

use std::{io, path::PathBuf};
pub mod repair;

use snafu::Snafu;
use strum::EnumIter;

use crate::{
    cli::{Args, UiMode},
    detect::{Registry, VersionRelation, compare},
    events::{Detail, Event, Events, Prompter, StepKind},
    integration::{self, HookJournal, Shell},
    model::{Choices, ExistingInstall, InstallKind, InstallRecord, Maintenance, Manifest},
    plugins::{Commands, Folders, Processes, WebView},
    transaction::{self, Fs, Payload, RecoveryFailure, Transaction},
    wizard::Wizard,
};

/// Stable lifecycle identifiers, serialized only through explicit discriminants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter)]
#[repr(u8)]
pub enum Phase {
    Init = 0,
    BeforeInstall = 1,
    StopApp = 2,
    AfterFiles = 3,
    AfterInstall = 4,
    BeforeUninstall = 5,
    AfterUninstall = 6,
    Launch = 7,
}

impl Phase {
    /// AfterUninstall failures leave cleanup pending. Other post-commit failures warn.
    pub fn abortable(self) -> bool {
        matches!(
            self,
            Self::Init
                | Self::BeforeInstall
                | Self::StopApp
                | Self::AfterFiles
                | Self::BeforeUninstall
        )
    }
}

/// A plugin keeps its own typed error; only the dispatch boundary erases its type.
pub type PluginError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Compatibility name for consumers of the phase-only interface.
pub use Hook as Plugin;
/// Built-ins declare choices and journal reversible writes during apply.
pub trait Hook: Send + Sync {
    fn prepare_uninstall(
        &self,
        _plan: &Plan,
        _cx: &mut Context<'_>,
        _scratch: &mut UninstallScratch,
    ) -> Result<(), PluginError> {
        Ok(())
    }
    fn options(&self) -> &'static [crate::options::HookOptionSpec] {
        &[]
    }
    fn probe_defaults(
        &self,
        _old: &ExistingInstall,
        _manifest: &Manifest,
        _probe: &mut Probe<'_>,
        _options: &mut crate::options::Options,
    ) -> io::Result<()> {
        Ok(())
    }
    fn apply(
        &self,
        _plan: &Plan,
        _cx: &mut Context<'_>,
        _journal: &mut integration::HookJournal,
    ) -> Result<(), integration::Error> {
        Ok(())
    }

    fn name(&self) -> &'static str;
    fn on(&self, _phase: Phase, _plan: &Plan, _cx: &mut Context<'_>) -> Result<(), PluginError> {
        Ok(())
    }
}

#[derive(Default)]
pub struct UninstallScratch {
    pub(crate) user: Vec<crate::system_state::Task>,
    pub(crate) machine: Vec<crate::system_state::Task>,
}
/// Effect ports borrowed for one worker invocation; no global service locators.
pub struct EffectPorts<'a> {
    pub fs: &'a mut dyn Fs,
    pub registry: &'a mut dyn Registry,
    pub shell: &'a mut dyn Shell,
    pub processes: &'a mut dyn Processes,
    pub commands: &'a mut dyn Commands,
    pub folders: &'a mut dyn Folders,
    pub webview: &'a mut dyn WebView,
    pub vc_runtime: &'a mut dyn crate::vc_runtime::Runtime,
    pub events: &'a mut dyn Events,
    pub prompter: &'a mut dyn Prompter,
}

pub struct Context<'a> {
    pub(crate) fs: &'a mut dyn Fs,
    pub(crate) registry: &'a mut dyn Registry,
    pub(crate) shell: &'a mut dyn Shell,
    pub(crate) processes: &'a mut dyn Processes,
    pub(crate) commands: &'a mut dyn Commands,
    pub(crate) folders: &'a mut dyn Folders,
    pub(crate) webview: &'a mut dyn WebView,
    pub(crate) vc_runtime: &'a mut dyn crate::vc_runtime::Runtime,
    pub events: &'a mut dyn Events,
    pub(crate) prompter: &'a mut dyn Prompter,
}

impl<'a> From<EffectPorts<'a>> for Context<'a> {
    fn from(p: EffectPorts<'a>) -> Self {
        Self {
            fs: p.fs,
            registry: p.registry,
            shell: p.shell,
            processes: p.processes,
            commands: p.commands,
            folders: p.folders,
            webview: p.webview,
            vc_runtime: p.vc_runtime,
            events: p.events,
            prompter: p.prompter,
        }
    }
}
pub struct Probe<'a> {
    pub(crate) registry: &'a mut dyn Registry,
    pub(crate) shell: &'a mut dyn Shell,
}
impl Probe<'_> {
    pub fn read_key(
        &mut self,
        hive: crate::detect::Hive,
        path: &str,
    ) -> io::Result<Option<crate::detect::Key>> {
        self.registry.read_key(hive, path)
    }
}
/// Execution operation; maintenance-uninstall is a full uninstall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Install,
    Uninstall,
}

/// Immutable inputs to lifecycle plugins and built-in steps.
#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: Mode,
    pub args: Args,
    pub choices: Choices,
    pub manifest: Manifest,
    pub existing: Option<ExistingInstall>,
    pub update: bool,
}

impl Plan {
    /// Snapshot the wizard. Session calls this again after choices/start authorization.
    pub fn from_wizard(wizard: &Wizard) -> Self {
        let choices = wizard.choices().clone();
        let existing = wizard.existing().cloned();
        let update = wizard.args().update;
        Self {
            mode: if choices.maintenance == Maintenance::Uninstall {
                Mode::Uninstall
            } else {
                Mode::Install
            },
            args: wizard.args().clone(),
            choices,
            manifest: wizard.manifest().clone(),
            existing,
            update,
        }
    }

    /// Construct from the bare stub's on-disk record, without a payload manifest.
    pub fn for_uninstall(
        spec: &crate::model::UninstallSpec,
        args: Args,
        mut choices: Choices,
    ) -> Self {
        choices.scope = spec.scope;
        choices.maintenance = Maintenance::Uninstall;
        Self {
            mode: Mode::Uninstall,
            update: args.update,
            args,
            existing: Some(spec.existing(choices.directory.clone())),
            manifest: spec.manifest(),
            choices,
        }
    }

    pub fn installed_image(&self) -> PathBuf {
        self.choices.directory.join(
            self.existing
                .as_ref()
                .map_or(&self.manifest.product.main_binary, |e| &e.main_binary),
        )
    }
    /// Complete uninstall identity persisted by the engine.
    pub fn record(&self) -> InstallRecord {
        let p = &self.manifest.product;
        let mut record = nyanpasu_installer_format::record::RecordIdentity {
            product_name: p.name.clone(),
            product_version: p.version.to_string(),
            identifier: p.identifier.clone(),
            manufacturer: p.manufacturer.clone(),
            main_binary_name: p.main_binary.clone(),
            scope: self.choices.scope,
            fixed_webview: self.manifest.plugins.webview == crate::model::WebViewMode::Fixed,
            installer: self.manifest.plugins.installer_options(),
        }
        .inventory(
            &self.choices.directory,
            self.manifest
                .files
                .iter()
                .map(|f| (f.path.clone(), f.sha256)),
        );
        if let Some(InstallKind::Recorded(old)) = self.existing.as_ref().map(|e| &e.kind) {
            record.extensions.clone_from(&old.extensions)
        }
        record
    }

    /// Previous inventory. NSIS takeover uses the bundle's known files plus the old
    /// main binary and uninstaller, so this is not a second product-specific file list.
    pub fn previous_files(&self) -> Vec<String> {
        match self.existing.as_ref().map(|e| &e.kind) {
            Some(InstallKind::Recorded(record)) => record.installed_paths.clone(),
            Some(InstallKind::Nsis | InstallKind::KnownFiles) => known_nsis_files(
                self.manifest.files.iter().map(|f| f.path.clone()),
                &self.existing.as_ref().expect("existing NSIS").main_binary,
            ),
            None => vec![],
        }
    }

    fn validate(&self, fs: &mut dyn Fs) -> Result<(), Error> {
        if self.choices.directory.as_os_str().is_empty() {
            return Err(Error::Plan {
                reason: PlanFailure::Directory,
            });
        }
        if !self.manifest.install_mode.allows(self.choices.scope) {
            return Err(Error::Plan {
                reason: PlanFailure::Scope,
            });
        }
        if let Some(old) = &self.existing {
            if self.mode == Mode::Install
                && let InstallKind::Recorded(record) = &old.kind
                && record.fixed_webview.is_some_and(|fixed| {
                    fixed != (self.manifest.plugins.webview == crate::model::WebViewMode::Fixed)
                })
            {
                return Err(Error::Plan {
                    reason: PlanFailure::Variant,
                });
            }
            if old.scope != self.choices.scope
                || !fs
                    .same_directory(&old.directory, &self.choices.directory)
                    .map_err(|source| Error::Location { source })?
            {
                return Err(Error::Plan {
                    reason: PlanFailure::ExistingLocation,
                });
            }
            if self.mode == Mode::Install
                && !self.manifest.allow_downgrades
                && compare(&old.version, &self.manifest.product.version)
                    == VersionRelation::Downgrade
            {
                return Err(Error::Plan {
                    reason: PlanFailure::Downgrade,
                });
            }
        } else if self.mode == Mode::Uninstall || self.update {
            return Err(Error::Plan {
                reason: PlanFailure::MissingInstallation,
            });
        }
        transaction::validate_relative(&self.manifest.product.main_binary)
            .map_err(|source| Error::Files { source })?;
        transaction::validate_set(self.previous_files().iter().map(String::as_str))
            .map_err(|source| Error::Files { source })?;
        if self.mode == Mode::Install {
            transaction::validate_set(self.manifest.files.iter().map(|file| file.path.as_str()))
                .map_err(|source| Error::Files { source })?;
            for required in [&self.manifest.product.main_binary, "uninstall.exe"] {
                if !self
                    .manifest
                    .files
                    .iter()
                    .any(|file| file.path.eq_ignore_ascii_case(required))
                {
                    return Err(Error::MissingFile {
                        path: required.into(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Known NSIS inventory input is the current externalBin/resource/main/runtime set.
/// Includes the old main binary, enabling renamed-main migration without running NSIS.
pub fn known_nsis_files(
    files: impl IntoIterator<Item = String>,
    old_main_binary: &str,
) -> Vec<String> {
    nyanpasu_installer_format::KnownNsisFileSet {
        main_binary_name: old_main_binary.into(),
        resources: files.into_iter().collect(),
        ..Default::default()
    }
    .paths()
}

/// Policy failures independently checked before any engine effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanFailure {
    Directory,
    Scope,
    ExistingLocation,
    Variant,
    MissingInstallation,
    Downgrade,
}

/// Engine errors retain their typed causes, including recovery failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Cannot normalize existing installation directory"))]
    Location { source: io::Error },
    #[snafu(display("Payload is missing required file {path}"))]
    MissingFile { path: String },
    #[snafu(display("Invalid execution plan: {reason:?}"))]
    Plan { reason: PlanFailure },
    #[snafu(display("Plugin {plugin} failed at {phase:?}"))]
    Plugin {
        phase: Phase,
        plugin: &'static str,
        source: PluginError,
    },
    #[snafu(display("File transaction failed"))]
    Files { source: transaction::Error },
    #[snafu(display("Integration step failed"))]
    Integration { source: integration::Error },
    #[snafu(display("Operation cancelled before commit"))]
    Cancelled,
    #[snafu(display("Cannot run legacy uninstaller {}", path.display()))]
    LegacyUninstall { path: PathBuf, source: io::Error },
    #[snafu(display("Legacy uninstaller exited with {code}"))]
    LegacyExit { code: i32 },
    #[snafu(display("Incomplete recovery after {original}"))]
    Recovery {
        original: Box<Error>,
        files: Vec<RecoveryFailure>,
        integrations: Vec<integration::Error>,
    },
}

/// The same ordered hook registry drives CLI switches, wizard defaults and execution.
pub struct Engine {
    plugins: Vec<Box<dyn Hook>>,
}

impl Engine {
    /// Registration order is execution order, including resumable uninstall cleanup.
    pub fn new(plugins: Vec<Box<dyn Hook>>) -> Self {
        Self {
            plugins: integration::hooks().into_iter().chain(plugins).collect(),
        }
    }
    pub(crate) fn hooks(&self) -> &[Box<dyn Hook>] {
        &self.plugins
    }
    pub fn specs(&self) -> impl Iterator<Item = &'static crate::options::HookOptionSpec> + '_ {
        self.plugins.iter().flat_map(|h| h.options())
    }
    pub fn parse(&self, raw: &str) -> Result<Args, crate::cli::Error> {
        Args::parse_with(raw, self.specs())
    }

    fn phase(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), Error> {
        cx.events.emit(Event::Phase(phase));
        for plugin in &self.plugins {
            if phase.abortable() && cx.events.cancelled() {
                return Err(Error::Cancelled);
            }
            if let Err(source) = plugin.on(phase, plan, cx) {
                if phase.abortable() || phase == Phase::AfterUninstall {
                    return Err(Error::Plugin {
                        phase,
                        plugin: plugin.name(),
                        source,
                    });
                }
                cx.events.emit(Event::Warning {
                    phase,
                    plugin: plugin.name(),
                    technical: source.to_string(),
                });
            }
        }
        if phase.abortable() && cx.events.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// Call after detection, before displaying the welcome screen; session calls once.
    pub fn initialize(&self, plan: &Plan, cx: &mut Context<'_>) -> Result<(), Error> {
        for option in &plan.args.unknown {
            cx.events.emit(Event::UnknownOption(option.clone()));
        }
        self.phase(Phase::Init, plan, cx)
    }

    /// Execute a previously authorized plan. Does not repeat Init or auto-launch an
    /// interactive install; the finish page calls `finish` after final choices.
    pub fn execute(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        payload: &mut dyn Payload,
    ) -> Result<(), Error> {
        plan.validate(cx.fs)?;
        let product = &plan.manifest.product;
        let _guard = cx
            .registry
            .product_guard(&product.identifier)
            .map_err(|source| Error::Location { source })?;
        integration::recover_selected(
            product,
            plan.choices.scope,
            &plan.choices.directory,
            cx.registry,
            cx.shell,
            cx.fs,
            cx.events,
        )
        .map_err(|source| Error::Location { source })?;
        let check = (|| -> io::Result<()> {
            if plan.mode == Mode::Install {
                crate::detect::reject_msi(cx.registry, product)?;
                if repair::Cleanup::load(plan, cx)?.is_some() {
                    return Err(io::Error::other(
                        "uninstall interrupted; resume from Apps and Features before setup",
                    ));
                }
            }
            let path = crate::detect::uninstall_key(product);
            if plan.existing.is_none() {
                for scope in <crate::Scope as strum::IntoEnumIterator>::iter() {
                    if cx.registry.read_key(scope.into(), &path)?.is_some() {
                        return Err(io::Error::other(
                            "installation appeared during setup, restart setup",
                        ));
                    }
                }
            } else if let Some(key) = cx.registry.read_key(plan.choices.scope.into(), &path)?
                && let Some(dir) = crate::detect::string(&key, "InstallLocation")
                && !cx.fs.same_directory(
                    std::path::Path::new(dir.trim_matches('"')),
                    &plan.choices.directory,
                )?
            {
                return Err(io::Error::other("installation moved during setup"));
            }
            if let Some(InstallKind::Recorded(snapshot)) = plan.existing.as_ref().map(|e| &e.kind)
                && repair::Cleanup::load(plan, cx)?.is_none()
                && let Some(bytes) = cx
                    .fs
                    .read_file(&plan.choices.directory.join(transaction::RECORD_NAME))?
            {
                let current = InstallRecord::from_json(&bytes).map_err(io::Error::other)?;
                if current.instance != snapshot.instance
                    || current.product_version != snapshot.product_version
                    || current.main_binary_name != snapshot.main_binary_name
                    || current.installed_paths != snapshot.installed_paths
                    || current.extensions != snapshot.extensions
                {
                    return Err(io::Error::other(
                        "installation inventory changed, restart setup",
                    ));
                }
            }
            Ok(())
        })();
        check.map_err(|source| Error::Location { source })?;
        if plan.mode == Mode::Uninstall {
            return self.uninstall(plan, cx, payload);
        }
        self.phase(Phase::BeforeInstall, plan, cx)?;
        if plan.choices.maintenance == Maintenance::UninstallFirst
            && !plan.args.update
            && let Some(old) = &plan.existing
        {
            match &old.kind {
                InstallKind::Nsis => {
                    self.phase(Phase::StopApp, plan, cx)?;
                    let path = old.directory.join("uninstall.exe");
                    let code = cx
                        .commands
                        .legacy_uninstall(&path, &old.directory)
                        .map_err(|source| Error::LegacyUninstall { path, source })?;
                    if code != 0 {
                        return Err(Error::LegacyExit { code });
                    }
                }
                InstallKind::Recorded(_) | InstallKind::KnownFiles => {
                    let mut removal = plan.clone();
                    removal.mode = Mode::Uninstall;
                    removal.update = true;
                    self.uninstall(&removal, cx, payload)?;
                }
            }
        }
        self.phase(Phase::StopApp, plan, cx)?;
        let record = plan.record();
        let tx = Transaction::apply(
            cx.fs,
            payload,
            cx.events,
            transaction::ChangeSet {
                root: &plan.choices.directory,
                files: &plan.manifest.files,
                old_files: &plan.previous_files(),
                new_record: Some(&record),
            },
        )
        .map_err(|source| Error::Files { source })?;
        let mut journal = HookJournal::new(plan, tx.work());
        let result = (|| {
            self.phase(Phase::AfterFiles, plan, cx)?;
            for hook in &self.plugins {
                hook.apply(plan, cx, &mut journal)
                    .map_err(|source| Error::Integration { source })?;
            }
            let mut record = record;
            record.receipts = journal.receipts.clone();
            tx.write_record(cx.fs, &record)
                .map_err(|source| Error::Files { source })?;
            if cx.events.cancelled() {
                return Err(Error::Cancelled);
            }
            Ok(())
        })();
        if let Err(error) = result {
            return Err(recover(error, tx, journal, cx));
        }
        if let Err(source) = tx.mark_committed(cx.fs) {
            return Err(recover(Error::Files { source }, tx, journal, cx));
        }
        commit(tx, Phase::AfterInstall, journal, cx);
        self.phase(Phase::AfterInstall, plan, cx)?;
        if plan.args.ui != UiMode::Interactive && plan.choices.launch_after {
            self.launch(plan, cx);
        }
        Ok(())
    }

    fn uninstall(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        payload: &mut dyn Payload,
    ) -> Result<(), Error> {
        self.phase(Phase::BeforeUninstall, plan, cx)?;
        let mut scratch = UninstallScratch::default();
        if !plan.update {
            for hook in &self.plugins {
                hook.prepare_uninstall(plan, cx, &mut scratch)
                    .map_err(|source| Error::Plugin {
                        phase: Phase::BeforeUninstall,
                        plugin: hook.name(),
                        source,
                    })?;
            }
        }
        let location = |source| Error::Location { source };
        let plugin = |source| Error::Plugin {
            phase: Phase::AfterUninstall,
            plugin: "Cleanup",
            source,
        };
        let previous = repair::Cleanup::load(plan, cx).map_err(location)?;
        let retry = previous.is_some();
        let mut cleanup =
            repair::Cleanup::prepare(plan, cx, scratch, previous).map_err(location)?;
        let permit = if cleanup.machine.is_empty() {
            None
        } else {
            Some(
                cx.commands
                    .authorize_cleanup(cleanup.machine.clone())
                    .map_err(location)?,
            )
        };
        progress(cx.events, StepKind::RemoveFiles);
        if !retry {
            let mut files = plan.previous_files();
            let mut repair = repair::RepairFiles::default();
            if !plan.update {
                files.retain(|n| {
                    !cleanup
                        .final_files
                        .iter()
                        .any(|last| n.eq_ignore_ascii_case(last))
                });
                repair = repair::RepairFiles::build(plan, cx, payload).map_err(location)?;
            }
            let specs = repair.specs();
            let tx = Transaction::apply_inner_plan(
                cx.fs,
                &mut repair,
                cx.events,
                transaction::ChangeSet {
                    root: &plan.choices.directory,
                    files: &specs,
                    old_files: &files,
                    new_record: None,
                },
                !plan.update,
            )
            .map_err(|source| Error::Files { source })?;
            let mut journal = HookJournal::new(plan, tx.work());
            let result = (|| {
                journal
                    .unregister(cx, plan)
                    .map_err(|source| Error::Integration { source })?;
                if plan.update {
                    journal
                        .remove_arp(cx.registry, plan)
                        .map_err(|source| Error::Integration { source })?;
                } else {
                    cleanup.publish(plan, cx, &mut journal).map_err(location)?;
                }
                if cx.events.cancelled() {
                    return Err(Error::Cancelled);
                }
                tx.mark_committed(cx.fs)
                    .map_err(|source| Error::Files { source })
            })();
            if let Err(error) = result {
                return Err(recover(error, tx, journal, cx));
            }
            commit(
                tx,
                if plan.update {
                    Phase::AfterInstall
                } else {
                    Phase::AfterUninstall
                },
                journal,
                cx,
            );
        }
        if let Some(authorized) = permit {
            let mut completed = vec![];
            let result = authorized.commit(cx, &mut completed);
            cleanup.machine.retain(|task| !completed.contains(task));
            cleanup.save(plan, cx).map_err(location)?;
            result.map_err(plugin)?;
            if !cleanup.machine.is_empty() {
                return Err(location(io::Error::other("incomplete cleanup response")));
            }
        }
        while let Some(task) = cleanup.user.first() {
            if !crate::plugins::run_tasks(
                cx,
                Phase::AfterUninstall,
                "RemoveIntegrations",
                std::slice::from_ref(task),
                crate::system_state::TaskContext::User,
            )
            .map_err(plugin)?
            {
                return Err(location(io::Error::other("user cleanup declined")));
            }
            cleanup.user.remove(0);
            cleanup.save(plan, cx).map_err(location)?;
        }
        if !cleanup.after_done {
            let mut resume = plan.clone();
            resume.choices.remove_data = cleanup.remove_data;
            self.phase(Phase::AfterUninstall, &resume, cx)?;
            if !plan.update {
                cleanup.after_done = true;
                cleanup.save(plan, cx).map_err(location)?;
            }
        }
        if !plan.update {
            // The separate, signed recovery entry and its inventory remain runnable
            // even if both original files are already in the last transaction's backup.
            let tx = Transaction::apply(
                cx.fs,
                payload,
                cx.events,
                transaction::ChangeSet {
                    root: &plan.choices.directory,
                    files: &[],
                    old_files: &cleanup.final_files,
                    new_record: None,
                },
            )
            .map_err(|source| Error::Files { source })?;
            let journal = HookJournal::new(plan, tx.work());
            if let Err(source) = tx.mark_committed(cx.fs) {
                return Err(recover(Error::Files { source }, tx, journal, cx));
            }
            commit(tx, Phase::AfterUninstall, journal, cx);
            cx.registry
                .write_key(
                    plan.choices.scope.into(),
                    &crate::detect::uninstall_key(&plan.manifest.product),
                    None,
                )
                .map_err(location)?;
            for path in [repair::STUB, repair::RECORD] {
                cx.fs
                    .remove_file(&plan.choices.directory.join(path))
                    .map_err(location)?;
            }
            cx.fs
                .remove_empty_dir(&plan.choices.directory.join(repair::DIR))
                .map_err(location)?;
        }
        cx.fs.unlock_install();
        let _ = cx.fs.remove_empty_dir(&plan.choices.directory);
        Ok(())
    }

    /// Finish-page effects use the final choice snapshot. Post-commit failures warn.
    pub fn finish(&self, plan: &Plan, cx: &mut Context<'_>) {
        if plan.mode != Mode::Install {
            return;
        }
        if plan.choices.launch_after {
            self.launch(plan, cx);
        }
    }

    fn launch(&self, plan: &Plan, cx: &mut Context<'_>) {
        // Launch is non-abortable; dispatch cannot return an error for this phase.
        let _ = self.phase(Phase::Launch, plan, cx);
        let path = plan
            .choices
            .directory
            .join(&plan.manifest.product.main_binary);
        if let Err(error) =
            cx.commands
                .launch_unelevated(&path, &plan.args.app_args, &plan.choices.directory)
        {
            cx.events.emit(Event::Warning {
                phase: Phase::Launch,
                plugin: "Launch",
                technical: error.to_string(),
            });
        }
    }
}

pub(crate) fn progress(events: &mut dyn Events, step: StepKind) {
    events.emit(Event::Progress {
        step,
        done: 0,
        total: 0,
        detail: Detail::None,
    });
}

fn recover(original: Error, tx: Transaction, journal: HookJournal, cx: &mut Context<'_>) -> Error {
    let integrations = journal.rollback(cx.registry, cx.shell);
    let files = if integrations.is_empty() {
        tx.rollback(cx.fs, cx.events)
    } else {
        vec![]
    };
    if integrations.is_empty() && files.is_empty() {
        original
    } else {
        Error::Recovery {
            original: Box::new(original),
            files,
            integrations,
        }
    }
}

fn commit(tx: Transaction, phase: Phase, journal: HookJournal, cx: &mut Context<'_>) {
    if let Err(error) = journal.clear(cx.registry) {
        cx.events.emit(Event::Warning {
            phase,
            plugin: "HookJournal",
            technical: error.to_string(),
        });
        return;
    }
    let work = tx.work().to_owned();
    for failure in tx.commit(cx.fs) {
        if phase == Phase::AfterUninstall
            && failure.path == work
            && let Err(e) = cx.fs.defer_uninstall_backup(&work)
        {
            cx.events.emit(Event::Warning {
                phase,
                plugin: "DeferredCleanup",
                technical: e.to_string(),
            });
        }
        cx.events.emit(Event::Warning {
            phase,
            plugin: "TransactionCleanup",
            technical: format!("{}: {}", failure.path.display(), failure.source),
        });
    }
}
