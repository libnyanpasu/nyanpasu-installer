//! Pure page flow and policy. The caller supplies directory/token facts through `Access`.

use std::path::PathBuf;

use snafu::Snafu;
use strum::EnumIter;

use crate::{
    cli::{Args, UiMode},
    detect::{VersionRelation, compare},
    model::{Choices, ExistingInstall, Maintenance, Manifest, Scope},
};

/// Every screen is a domain value; passive rendering is not a frontend decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter)]
pub enum Screen {
    Welcome,
    Options,
    Maintenance,
    License,
    Progress,
    PassiveProgress,
    Finished,
    Failed,
    Uninstall,
}

/// How the stub entered the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumIter)]
pub enum Workflow {
    Setup,
    Uninstall,
}

/// Typed outcome suitable for localization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    DowngradeDenied,
    DirectoryUnwritable,
    Cancelled,
    Installation,
    Uninstallation,
}

/// Environment observations, queried by the session through OS ports.
#[derive(Clone, Copy, Debug)]
pub struct Access {
    pub directory_writable: bool,
    pub elevated: bool,
}

/// Result of the last policy check before a worker may touch the installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartAction {
    Run,
    Elevate,
    DirectoryUnwritable,
}

/// Domain operation identifiers for transition failures and localization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter)]
pub enum Action {
    Next,
    Back,
    Customize,
    QuickInstall,
    SelectScope,
    SetInstallDir,
    ChooseMaintenance,
    ShowLicense,
    SetOption,
    SetRemoveData,
    SetLaunchAfter,
    SetLanguage,
    Start,
    Complete,
}

/// Default directories are resolved through known-folder adapters, never here.
#[derive(Clone, Debug)]
pub struct Defaults {
    pub current_user: PathBuf,
    pub all_users: PathBuf,
    pub language: String,
}

/// Invalid transitions retain the attempted screen and policy context.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Action {action:?} unavailable on {screen:?}"))]
    Transition { screen: Screen, action: Action },
    #[snafu(display("Scope {scope:?} is not available"))]
    Scope { scope: Scope },
    #[snafu(display("Existing installation scope/directory must be preserved"))]
    ExistingLocation,
    #[snafu(display("Downgrade is disabled"))]
    Downgrade,
    #[snafu(display("Empty installation directory"))]
    Directory,
    #[snafu(display("Maintenance choice {choice:?} unavailable"))]
    Maintenance { choice: Maintenance },
    #[snafu(display("Uninstall requires a detected installation"))]
    MissingInstallation,
}

/// Sole owner of screen and choices, consumed as pure data by `Plan::from_wizard`.
#[derive(Clone, Debug)]
pub struct Wizard {
    args: Args,
    manifest: Manifest,
    existing: Option<ExistingInstall>,
    choices: Choices,
    defaults: Defaults,
    workflow: Workflow,
    screen: Screen,
    history: Vec<Screen>,
    running: bool,
    failure: Option<FailureKind>,
    unwritable: bool,
}

impl Wizard {
    /// Initialize page flow. A selected existing installation pins its scope/directory.
    pub fn new(
        args: Args,
        existing: Option<ExistingInstall>,
        manifest: Manifest,
        defaults: Defaults,
        workflow: Workflow,
    ) -> Result<Self, Error> {
        if workflow == Workflow::Uninstall && existing.is_none() {
            return Err(Error::MissingInstallation);
        }
        let scope = args
            .scope
            .or_else(|| existing.as_ref().map(|e| e.scope))
            .unwrap_or_else(|| {
                if manifest.install_mode == crate::model::InstallMode::AllUsers {
                    Scope::AllUsers
                } else {
                    Scope::CurrentUser
                }
            });
        if !manifest.install_mode.allows(scope) {
            return Err(Error::Scope { scope });
        }
        let directory = (workflow == Workflow::Uninstall)
            .then(|| existing.as_ref().map(|e| e.directory.clone()))
            .flatten()
            .or_else(|| args.directory.clone())
            .or_else(|| existing.as_ref().map(|e| e.directory.clone()))
            .unwrap_or_else(|| match scope {
                Scope::CurrentUser => defaults.current_user.clone(),
                Scope::AllUsers => defaults.all_users.clone(),
            });
        let mut choices = args.elevated.clone().unwrap_or(Choices {
            scope,
            directory,
            maintenance: if workflow == Workflow::Uninstall {
                Maintenance::Uninstall
            } else {
                Maintenance::Overwrite
            },
            options: crate::options::defaults(&args, existing.is_some(), Some(&manifest.plugins)),
            remove_data: !args.update && workflow == Workflow::Uninstall && args.delete_app_data,
            launch_after: if args.ui == UiMode::Interactive && !args.update {
                true
            } else {
                args.relaunch
            },
            language: crate::integration::language_id(&defaults.language).to_string(),
        });
        choices.language = crate::integration::language_id(&choices.language).to_string();
        if !manifest.install_mode.allows(choices.scope) {
            return Err(Error::Scope {
                scope: choices.scope,
            });
        }
        if let Some(e) = &existing
            && e.scope != choices.scope
        {
            return Err(Error::ExistingLocation);
        }
        let screen = if args.ui == UiMode::Passive {
            Screen::PassiveProgress
        } else if args.ui == UiMode::Silent || args.elevated.is_some() {
            Screen::Progress
        } else if workflow == Workflow::Uninstall {
            Screen::Uninstall
        } else {
            Screen::Welcome
        };
        let mut wizard = Self {
            args,
            manifest,
            existing,
            choices,
            defaults,
            workflow,
            screen,
            history: vec![],
            running: false,
            failure: None,
            unwritable: false,
        };
        if wizard.downgrade_denied() {
            wizard.screen = Screen::Failed;
            wizard.failure = Some(FailureKind::DowngradeDenied);
        }
        Ok(wizard)
    }

    /// Normalize both requested and detected locations through the filesystem port.
    pub fn normalize(&mut self, fs: &mut dyn crate::transaction::Fs) -> std::io::Result<()> {
        self.defaults.current_user = fs.normalize(&self.defaults.current_user)?;
        self.defaults.all_users = fs.normalize(&self.defaults.all_users)?;
        self.choices.directory = fs.normalize(&self.choices.directory)?;
        if let Some(old) = &mut self.existing {
            old.directory = fs.normalize(&old.directory)?;
            if !fs.same_directory(&old.directory, &self.choices.directory)? {
                return Err(std::io::Error::other(
                    "existing installation location is locked",
                ));
            }
            self.choices.directory = old.directory.clone();
        }
        Ok(())
    }
    /// Fully evaluated action availability, consumed directly by frontends.
    pub fn actions(&self) -> Vec<Action> {
        use strum::IntoEnumIterator;
        Action::iter()
            .filter(|action| {
                let mut w = self.clone();
                match action {
                    Action::Next => w.next().is_ok(),
                    Action::Back => w.back().is_ok(),
                    Action::Customize => w.customize().is_ok(),
                    Action::QuickInstall => w.quick_install().is_ok(),
                    Action::SelectScope => {
                        self.existing.is_none() && w.select_scope(w.choices.scope).is_ok()
                    }
                    Action::SetInstallDir => {
                        self.existing.is_none()
                            && w.set_install_dir(w.choices.directory.clone()).is_ok()
                    }
                    Action::ChooseMaintenance => {
                        w.choose_maintenance(w.choices.maintenance).is_ok()
                    }
                    Action::ShowLicense => w.show_license().is_ok(),
                    Action::SetOption => {
                        self.screen == Screen::Options
                            && self.choices.options.values().any(|state| !state.disabled)
                    }
                    Action::SetRemoveData => w.set_remove_data(w.choices.remove_data).is_ok(),
                    Action::SetLaunchAfter => w.set_launch_after(w.choices.launch_after).is_ok(),
                    Action::SetLanguage => w.set_language(w.choices.language.clone()).is_ok(),
                    Action::Start => w
                        .start(Access {
                            directory_writable: true,
                            elevated: true,
                        })
                        .is_ok(),
                    Action::Complete => false,
                }
            })
            .collect()
    }
    pub(crate) fn fail(&mut self, failure: FailureKind) {
        self.running = false;
        self.failure = Some(failure);
        self.screen = Screen::Failed;
    }
    pub fn probe_options(
        &mut self,
        engine: &crate::engine::Engine,
        registry: &mut dyn crate::detect::Registry,
        shell: &mut dyn crate::integration::Shell,
    ) -> std::io::Result<()> {
        if self.args.elevated.is_none() {
            self.choices.options = crate::options::defaults_with(
                &self.args,
                self.existing.is_some(),
                Some(&self.manifest.plugins),
                engine.specs(),
            );
        }
        if self.args.elevated.is_none()
            && self.workflow == Workflow::Setup
            && let Some(old) = &self.existing
        {
            for hook in engine.hooks() {
                hook.probe_defaults(
                    old,
                    &self.manifest,
                    &mut crate::engine::Probe { registry, shell },
                    &mut self.choices.options,
                )?;
            }
        }
        Ok(())
    }
    /// Current screen.
    pub fn screen(&self) -> Screen {
        self.screen
    }
    /// Current choices, read-only to keep transitions enforceable.
    pub fn choices(&self) -> &Choices {
        &self.choices
    }
    /// Parsed command-line policy.
    pub fn args(&self) -> &Args {
        &self.args
    }
    /// Bundle policy and inventory.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    /// Selected previous installation.
    pub fn existing(&self) -> Option<&ExistingInstall> {
        self.existing.as_ref()
    }
    /// Failure to render, if any.
    pub fn failure(&self) -> Option<FailureKind> {
        self.failure
    }
    /// True after successful start authorization, including an elevated continuation.
    pub fn is_running(&self) -> bool {
        self.running
    }

    fn ensure(&self, action: Action, allowed: bool) -> Result<(), Error> {
        if allowed && !self.running {
            Ok(())
        } else {
            Err(Error::Transition {
                screen: self.screen,
                action,
            })
        }
    }
    fn go(&mut self, screen: Screen) {
        self.history.push(self.screen);
        self.screen = screen;
    }
    fn preparation_screen(&self) -> Screen {
        if self.existing.is_some() && !self.args.update {
            Screen::Maintenance
        } else {
            Screen::Progress
        }
    }
    /// Whether installing over the existing version in place is permitted.
    pub fn overwrite_allowed(&self) -> bool {
        self.manifest.allow_downgrades
            || !self.existing.as_ref().is_some_and(|e| {
                compare(&e.version, &self.manifest.product.version) == VersionRelation::Downgrade
            })
    }

    fn downgrade_denied(&self) -> bool {
        self.choices.maintenance != Maintenance::Uninstall && !self.overwrite_allowed()
    }

    /// Welcome's customize action.
    pub fn customize(&mut self) -> Result<(), Error> {
        self.ensure(Action::Customize, self.screen == Screen::Welcome)?;
        self.go(Screen::Options);
        Ok(())
    }
    /// Welcome's quick installation retains the maintenance decision when needed.
    pub fn quick_install(&mut self) -> Result<(), Error> {
        self.ensure(Action::QuickInstall, self.screen == Screen::Welcome)?;
        self.go(self.preparation_screen());
        Ok(())
    }
    /// Advance one page. Worker launch is a separate `start` operation.
    #[allow(clippy::should_implement_trait)] // Domain operation specified by the facade, not an iterator.
    pub fn next(&mut self) -> Result<(), Error> {
        self.ensure(
            Action::Next,
            matches!(
                self.screen,
                Screen::Welcome | Screen::Options | Screen::Maintenance | Screen::Uninstall
            ),
        )?;
        let next = match self.screen {
            Screen::Welcome => Screen::Options,
            Screen::Options => self.preparation_screen(),
            Screen::Maintenance if self.choices.maintenance == Maintenance::Uninstall => {
                Screen::Uninstall
            }
            Screen::Maintenance => {
                if self.downgrade_denied() {
                    return Err(Error::Downgrade);
                }
                Screen::Progress
            }
            Screen::Uninstall => Screen::Progress,
            _ => unreachable!(),
        };
        self.go(next);
        Ok(())
    }
    /// Return along the actual route (quick installation may have skipped Options).
    pub fn back(&mut self) -> Result<(), Error> {
        self.ensure(
            Action::Back,
            matches!(
                self.screen,
                Screen::Options | Screen::Maintenance | Screen::License | Screen::Uninstall
            ) && !self.history.is_empty(),
        )?;
        self.screen = self.history.pop().expect("checked history");
        Ok(())
    }
    /// Select a supported scope; a customized path survives scope changes.
    pub fn select_scope(&mut self, scope: Scope) -> Result<(), Error> {
        self.ensure(Action::SelectScope, self.screen == Screen::Options)?;
        if !self.manifest.install_mode.allows(scope) {
            return Err(Error::Scope { scope });
        }
        if self.existing.as_ref().is_some_and(|e| e.scope != scope) {
            return Err(Error::ExistingLocation);
        }
        let old_default = match self.choices.scope {
            Scope::CurrentUser => &self.defaults.current_user,
            Scope::AllUsers => &self.defaults.all_users,
        };
        if same_path(&self.choices.directory, old_default) {
            self.choices.directory = match scope {
                Scope::CurrentUser => self.defaults.current_user.clone(),
                Scope::AllUsers => self.defaults.all_users.clone(),
            };
        }
        self.choices.scope = scope;
        self.unwritable = false;
        Ok(())
    }
    /// Set the path returned by the frontend's folder picker.
    pub fn set_install_dir(&mut self, directory: PathBuf) -> Result<(), Error> {
        self.ensure(Action::SetInstallDir, self.screen == Screen::Options)?;
        if directory.as_os_str().is_empty() {
            return Err(Error::Directory);
        }
        if self
            .existing
            .as_ref()
            .is_some_and(|e| !same_path(&e.directory, &directory))
        {
            return Err(Error::ExistingLocation);
        }
        self.choices.directory = directory;
        self.unwritable = false;
        Ok(())
    }
    /// Same-version maintenance may switch the primary action to uninstall.
    pub fn choose_maintenance(&mut self, choice: Maintenance) -> Result<(), Error> {
        self.ensure(
            Action::ChooseMaintenance,
            self.screen == Screen::Maintenance,
        )?;
        if choice == Maintenance::Uninstall
            && !self.existing.as_ref().is_some_and(|e| {
                compare(&e.version, &self.manifest.product.version) == VersionRelation::Same
            })
        {
            return Err(Error::Maintenance { choice });
        }
        if choice == Maintenance::Overwrite && !self.overwrite_allowed() {
            return Err(Error::Maintenance { choice });
        }
        self.choices.maintenance = choice;
        Ok(())
    }
    /// Open a viewer; installing implies acceptance, never a separate gate.
    pub fn show_license(&mut self) -> Result<(), Error> {
        self.ensure(
            Action::ShowLicense,
            self.manifest.has_license && matches!(self.screen, Screen::Welcome | Screen::Options),
        )?;
        self.go(Screen::License);
        Ok(())
    }
    pub fn directory_unwritable(&self) -> bool {
        self.unwritable
    }
    pub fn set_option(&mut self, id: &str, enabled: bool) -> Result<(), Error> {
        self.ensure(
            Action::SetOption,
            self.screen == Screen::Options
                && self.choices.options.get(id).is_some_and(|s| !s.disabled),
        )?;
        let state = self.choices.options.get_mut(id).unwrap();
        state.checked = enabled;
        state.preserve = false;
        Ok(())
    }
    /// Uninstall data deletion is always opt-in.
    pub fn set_remove_data(&mut self, enabled: bool) -> Result<(), Error> {
        self.ensure(Action::SetRemoveData, self.screen == Screen::Uninstall)?;
        self.choices.remove_data = enabled;
        Ok(())
    }
    /// Finish-page launch choice.
    pub fn set_launch_after(&mut self, enabled: bool) -> Result<(), Error> {
        self.ensure(
            Action::SetLaunchAfter,
            matches!(self.screen, Screen::Options | Screen::Finished),
        )?;
        self.choices.launch_after = enabled;
        Ok(())
    }
    /// The session supplies the system UI language as a default.
    pub fn set_language(&mut self, language: String) -> Result<(), Error> {
        self.ensure(Action::SetLanguage, self.screen == Screen::Welcome)?;
        self.choices.language = crate::integration::language_id(&language).to_string();
        Ok(())
    }
    /// Enforce policy immediately before execution. A private CLI flag cannot bypass UAC.
    pub fn start(&mut self, access: Access) -> Result<StartAction, Error> {
        self.ensure(
            Action::Start,
            matches!(self.screen, Screen::Progress | Screen::PassiveProgress),
        )?;
        if self.downgrade_denied() {
            return Err(Error::Downgrade);
        }
        if self.choices.directory.as_os_str().is_empty() {
            return Err(Error::Directory);
        }
        self.unwritable = !access.directory_writable;
        if self.unwritable && self.choices.scope == Scope::CurrentUser {
            if self.args.ui == UiMode::Interactive {
                self.screen = Screen::Options;
            } else {
                self.failure = Some(FailureKind::DirectoryUnwritable);
                self.screen = Screen::Failed;
            }
            return Ok(StartAction::DirectoryUnwritable);
        }
        let needs_elevation = self.choices.scope == Scope::AllUsers;
        if needs_elevation && !access.elevated {
            return Ok(StartAction::Elevate);
        }
        self.running = true;
        Ok(StartAction::Run)
    }
    /// Apply the engine result. Passive/silent completion asks the session to close.
    pub fn complete(&mut self, result: Result<(), FailureKind>) -> Result<bool, Error> {
        if !self.running {
            return Err(Error::Transition {
                screen: self.screen,
                action: Action::Complete,
            });
        }
        self.running = false;
        self.failure = result.err();
        self.screen = if self.failure.is_some() {
            Screen::Failed
        } else {
            Screen::Finished
        };
        Ok(self.args.ui != UiMode::Interactive)
    }
    /// Whether this is an uninstaller entry, independently of a maintenance selection.
    pub fn workflow(&self) -> Workflow {
        self.workflow
    }
}

// These paths are normalized by the session's Fs port. The pure machine only
// compares spelling; execution repeats the filesystem-backed identity check.
fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .eq_ignore_ascii_case(b.to_string_lossy().replace('\\', "/").trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstallKind, InstallMode, PluginOptions, Product, WebViewMode};
    use strum::IntoEnumIterator;

    fn sample() -> Wizard {
        let manifest = Manifest {
            product: Product {
                name: "B1 Test".into(),
                manufacturer: "B1".into(),
                identifier: "invalid.b1".into(),
                version: "2.0.0".parse().unwrap(),
                main_binary: "test.exe".into(),
            },
            install_mode: InstallMode::Both,
            allow_downgrades: true,
            has_license: true,
            files: vec![],
            plugins: PluginOptions {
                preserve_running: vec![],
                license_name: None,
                cli_path: false,
                graceful: vec![],
                graceful_timeout_ms: 10000,
                system_proxy: Default::default(),
                dir_pointer: None,
                processes: vec![],
                service: None,
                app_data: vec![],
                protocols: vec![],
                run_value: None,
                webview: WebViewMode::Fixed,
                vc_runtime: None,
            },
        };
        let existing = ExistingInstall {
            scope: Scope::CurrentUser,
            directory: "/test".into(),
            version: "2.0.0".parse().unwrap(),
            main_binary: "test.exe".into(),
            kind: InstallKind::Nsis,
        };
        Wizard::new(
            Args::default(),
            Some(existing),
            manifest,
            Defaults {
                current_user: "/user".into(),
                all_users: "/machine".into(),
                language: "en".into(),
            },
            Workflow::Setup,
        )
        .unwrap()
    }

    #[test]
    fn data_deletion_switch_only_applies_to_uninstall() {
        for workflow in Workflow::iter() {
            let sample = sample();
            let wizard = Wizard::new(
                Args::parse("/S /DELETEAPPDATA").unwrap(),
                sample.existing,
                sample.manifest,
                sample.defaults,
                workflow,
            )
            .unwrap();
            assert_eq!(wizard.choices.remove_data, workflow == Workflow::Uninstall);
        }
    }

    #[test]
    fn all_screens_have_explicit_legal_and_illegal_actions() {
        for screen in Screen::iter() {
            for action in Action::iter() {
                let mut wizard = sample();
                wizard.screen = screen;
                wizard.history.push(Screen::Welcome);
                let allowed = match action {
                    Action::Next => matches!(
                        screen,
                        Screen::Welcome | Screen::Options | Screen::Maintenance | Screen::Uninstall
                    ),
                    Action::Back => matches!(
                        screen,
                        Screen::Options | Screen::Maintenance | Screen::License | Screen::Uninstall
                    ),
                    Action::Customize | Action::QuickInstall | Action::SetLanguage => {
                        screen == Screen::Welcome
                    }
                    Action::SelectScope | Action::SetInstallDir => screen == Screen::Options,
                    Action::ChooseMaintenance => screen == Screen::Maintenance,
                    Action::ShowLicense => matches!(screen, Screen::Welcome | Screen::Options),
                    Action::SetOption => screen == Screen::Options,
                    Action::SetLaunchAfter => {
                        matches!(screen, Screen::Options | Screen::Finished)
                    }
                    Action::SetRemoveData => screen == Screen::Uninstall,
                    Action::Start => matches!(screen, Screen::Progress | Screen::PassiveProgress),
                    Action::Complete => false,
                };
                let ok = match action {
                    Action::Next => wizard.next().is_ok(),
                    Action::Back => wizard.back().is_ok(),
                    Action::Customize => wizard.customize().is_ok(),
                    Action::QuickInstall => wizard.quick_install().is_ok(),
                    Action::SelectScope => wizard.select_scope(Scope::CurrentUser).is_ok(),
                    Action::SetInstallDir => wizard.set_install_dir("/test".into()).is_ok(),
                    Action::ChooseMaintenance => wizard
                        .choose_maintenance(Maintenance::UninstallFirst)
                        .is_ok(),
                    Action::ShowLicense => wizard.show_license().is_ok(),
                    Action::SetOption => wizard.set_option(crate::options::DESKTOP, true).is_ok(),
                    Action::SetRemoveData => wizard.set_remove_data(true).is_ok(),
                    Action::SetLaunchAfter => wizard.set_launch_after(true).is_ok(),
                    Action::SetLanguage => wizard.set_language("en".into()).is_ok(),
                    Action::Start => wizard
                        .start(Access {
                            directory_writable: true,
                            elevated: false,
                        })
                        .is_ok(),
                    Action::Complete => wizard.complete(Ok(())).is_ok(),
                };
                assert_eq!(ok, allowed, "{screen:?}: {action:?}");
            }
        }
    }

    #[test]
    fn active_worker_locks_all_choices_and_terminal_result() {
        let mut wizard = sample();
        wizard.screen = Screen::Progress;
        assert_eq!(
            wizard
                .start(Access {
                    directory_writable: true,
                    elevated: false
                })
                .unwrap(),
            StartAction::Run
        );
        assert!(
            wizard
                .start(Access {
                    directory_writable: true,
                    elevated: false
                })
                .is_err()
        );
        assert!(wizard.next().is_err());
        assert!(wizard.back().is_err());
        assert!(wizard.set_launch_after(false).is_err());
        assert!(wizard.set_install_dir("/new".into()).is_err());
        assert!(!wizard.complete(Err(FailureKind::Installation)).unwrap());
        assert_eq!(wizard.screen(), Screen::Failed);
        assert_eq!(wizard.failure(), Some(FailureKind::Installation));
        assert!(wizard.complete(Ok(())).is_err());
    }

    #[test]
    fn fixed_scope_and_uninstaller_entry() {
        for mode in InstallMode::iter() {
            for scope in Scope::iter() {
                let mut sample = sample();
                sample.manifest.install_mode = mode;
                let result = Wizard::new(
                    Args {
                        scope: Some(scope),
                        ..Args::default()
                    },
                    None,
                    sample.manifest,
                    sample.defaults,
                    Workflow::Setup,
                );
                assert_eq!(result.is_ok(), mode.allows(scope));
            }
        }
        let sample = sample();
        let mut wizard = Wizard::new(
            Args::default(),
            sample.existing.clone(),
            sample.manifest.clone(),
            sample.defaults.clone(),
            Workflow::Uninstall,
        )
        .unwrap();
        assert_eq!(wizard.screen(), Screen::Uninstall);
        assert!(wizard.back().is_err());
        wizard.set_remove_data(true).unwrap();
        wizard.next().unwrap();
        assert_eq!(
            wizard
                .start(Access {
                    directory_writable: true,
                    elevated: false
                })
                .unwrap(),
            StartAction::Run
        );
        assert!(
            Wizard::new(
                Args::default(),
                None,
                sample.manifest,
                sample.defaults,
                Workflow::Uninstall
            )
            .is_err()
        );
    }
}
