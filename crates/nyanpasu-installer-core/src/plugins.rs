//! Built-in lifecycle plugins and their effect ports.
//!
//! AppHook is protocol only: `<main.exe> --nyanpasu-installer-hook
//! <after-install|before-update|after-update|before-uninstall> <version>`.
//! It is disabled/unimplemented. A future adapter must launch unelevated, use the
//! install directory as cwd, and enforce 30/15/15/30 second timeouts respectively.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    cli::UiMode,
    engine::{Context, Phase, Plan, Plugin, PluginError},
    events::{Answer, Detail, Event, Prompt, StepKind},
    model::{Scope, WebViewMode},
};

/// Process operations must enforce scope: CurrentUser means current user session only.
pub trait Processes: Send {
    fn wait_for_exit(
        &mut self,
        executable: &Path,
        scope: Scope,
        timeout: Duration,
    ) -> io::Result<bool>;
    fn locking(&mut self, directory: &Path, scope: Scope) -> io::Result<Vec<String>>;
    fn running(&mut self, names: &[String], scope: Scope) -> io::Result<Vec<String>>;
    fn close_locked(&mut self, directory: &Path, scope: Scope) -> io::Result<()>;
    fn terminate(&mut self, names: &[String], scope: Scope) -> io::Result<()>;
}

/// How a synchronous helper command is executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunAs {
    Current,
    Elevated,
}

/// Helper process and unelevated app launch. The legacy NSIS command receives its
/// raw `_?=` suffix without re-quoting it as an ordinary argv element.
pub trait Commands: Send {
    /// One elevated helper must run uninstall and cleanup in the same process.
    fn remove_service(&mut self, executable: &Path, data_dir: &Path) -> io::Result<i32>;

    fn run(&mut self, executable: &Path, arguments: &[&str], run_as: RunAs) -> io::Result<i32>;
    fn legacy_uninstall(&mut self, executable: &Path, directory: &Path) -> io::Result<i32>;
    fn launch_unelevated(
        &mut self,
        executable: &Path,
        raw_arguments: &str,
        directory: &Path,
    ) -> io::Result<()>;
}

/// Known-folder expansion. Reject unknown tokens, traversal and paths resolving
/// to a known-folder root itself; cleanup targets must be product subdirectories.
pub trait Folders: Send {
    fn resolve(&mut self, template: &str) -> io::Result<PathBuf>;
}

/// Runtime dependency adapter. Installation waits for bootstrapper completion and
/// returns an error for failed exit codes; detection handles the three registry views.
pub trait WebView: Send {
    fn installed(&mut self) -> io::Result<bool>;
    fn install(&mut self, mode: &WebViewMode) -> io::Result<()>;
}

/// Standard plugin registration order; all product-specific values come from Plan.
pub fn builtins() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(stop_core::StopCoreViaService),
        Box::new(stop_processes::StopProcesses),
        Box::new(remove_service::RemoveService),
        Box::new(remove_integrations::RemoveIntegrations),
        Box::new(remove_app_data::RemoveAppData),
        Box::new(webview::WebView2),
    ]
}

fn warn(cx: &mut Context<'_>, phase: Phase, plugin: &'static str, error: impl std::fmt::Display) {
    cx.events.emit(Event::Warning {
        phase,
        plugin,
        technical: error.to_string(),
    });
}

/// Optional service RPC before replacing files. Service failures are warnings.
pub mod stop_core {
    use super::*;
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Cannot resolve service path {path}"))]
        Resolve { path: String, source: io::Error },
        #[snafu(display("Cannot stop core through {}", path.display()))]
        Stop { path: PathBuf, source: io::Error },
        #[snafu(display("Service stop-core exited with {code}"))]
        Exit { code: i32 },
    }
    /// Runs `rpc stop-core` if the configured executable exists.
    pub struct StopCoreViaService;
    impl Plugin for StopCoreViaService {
        fn name(&self) -> &'static str {
            "StopCoreViaService"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if !matches!(phase, Phase::StopApp | Phase::BeforeUninstall) {
                return Ok(());
            }
            let Some(service) = &plan.manifest.plugins.service else {
                return Ok(());
            };
            let result = (|| -> Result<(), Error> {
                let path = cx
                    .folders
                    .resolve(&service.path)
                    .map_err(|source| Error::Resolve {
                        path: service.path.clone(),
                        source,
                    })?;
                if cx.fs.exists(&path).map_err(|source| Error::Stop {
                    path: path.clone(),
                    source,
                })? {
                    let code = cx
                        .commands
                        .run(&path, &["rpc", "stop-core"], RunAs::Current)
                        .map_err(|source| Error::Stop { path, source })?;
                    if code != 0 {
                        return Err(Error::Exit { code });
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                warn(cx, phase, self.name(), error);
            }
            Ok(())
        }
    }
}

/// Graceful bounded wait, Restart Manager, then configured process names.
pub mod stop_processes {
    use super::*;
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Process operation {step:?} for {} failed", directory.display()))]
        Process {
            step: Step,
            directory: PathBuf,
            source: io::Error,
        },
        #[snafu(display("User declined process termination"))]
        Declined,
    }
    /// Process operation used in technical diagnostics.
    #[derive(Clone, Copy, Debug)]
    pub enum Step {
        Wait,
        FindLocks,
        FindNames,
        CloseLocks,
        Terminate,
    }
    /// Stops only the scope and configured process set approved by core policy.
    pub struct StopProcesses;
    impl Plugin for StopProcesses {
        fn name(&self) -> &'static str {
            "StopProcesses"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if !matches!(phase, Phase::StopApp | Phase::BeforeUninstall) {
                return Ok(());
            }
            let directory = &plan.choices.directory;
            let scope = plan.choices.scope;
            let error = |step, source| Error::Process {
                step,
                directory: directory.clone(),
                source,
            };
            let main = plan
                .existing
                .as_ref()
                .map(|e| &e.main_binary)
                .unwrap_or(&plan.manifest.product.main_binary);
            cx.events.emit(Event::Progress {
                step: StepKind::StopApps,
                done: 0,
                total: 0,
                detail: Detail::WaitingForApp { name: main.clone() },
            });
            cx.processes
                .wait_for_exit(&directory.join(main), scope, Duration::from_secs(5))
                .map_err(|e| error(Step::Wait, e))?;
            let mut names = plan.manifest.plugins.processes.clone();
            names.push(main.clone());
            let mut running = cx
                .processes
                .locking(directory, scope)
                .map_err(|e| error(Step::FindLocks, e))?;
            running.extend(
                cx.processes
                    .running(&names, scope)
                    .map_err(|e| error(Step::FindNames, e))?,
            );
            running.sort_by_key(|s| s.to_lowercase());
            running.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            if running.is_empty() {
                return Ok(());
            }
            let answer = if plan.args.ui == UiMode::Interactive {
                cx.prompter.ask(Prompt::ProcessesRunning { names: running })
            } else {
                Answer::Terminate
            };
            if answer == Answer::Cancel {
                return Err(Box::new(Error::Declined));
            }
            cx.processes
                .close_locked(directory, scope)
                .map_err(|e| error(Step::CloseLocks, e))?;
            let remaining = cx
                .processes
                .running(&names, scope)
                .map_err(|e| error(Step::FindNames, e))?;
            if !remaining.is_empty() {
                cx.processes
                    .terminate(&remaining, scope)
                    .map_err(|e| error(Step::Terminate, e))?;
            }
            Ok(())
        }
    }
}

/// Service uninstall uses its own elevation, not an elevated per-user uninstaller.
pub mod remove_service {
    use super::*;
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Cannot resolve service path {path}"))]
        Resolve { path: String, source: io::Error },
        #[snafu(display("Cannot remove service at {}", path.display()))]
        Remove { path: PathBuf, source: io::Error },
        #[snafu(display("Service uninstall exited with {code}"))]
        Exit { code: i32 },
    }
    /// Uninstalls the optional service and attempts directory cleanup even on failure.
    pub struct RemoveService;
    impl Plugin for RemoveService {
        fn name(&self) -> &'static str {
            "RemoveService"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if phase != Phase::AfterUninstall || plan.update {
                return Ok(());
            }
            let Some(service) = &plan.manifest.plugins.service else {
                return Ok(());
            };
            let path = cx
                .folders
                .resolve(&service.path)
                .map_err(|source| Error::Resolve {
                    path: service.path.clone(),
                    source,
                })?;
            let data = cx
                .folders
                .resolve(&service.data_dir)
                .map_err(|source| Error::Resolve {
                    path: service.data_dir.clone(),
                    source,
                })?;
            let code = cx
                .commands
                .remove_service(&path, &data)
                .map_err(|source| Error::Remove { path, source })?;
            if !matches!(code, 0 | 100 | 102) {
                warn(cx, phase, self.name(), Error::Exit { code });
            }
            Ok(())
        }
    }
}

/// Removal of runtime-created autorun and URL handler registrations.
pub mod remove_integrations {
    use super::*;
    use crate::detect::Hive;
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Cannot remove integration {hive:?}\\{path}"))]
        Remove {
            hive: Hive,
            path: String,
            source: io::Error,
        },
    }
    /// Uses the supplied product name and protocol set; no real product identity is embedded.
    pub struct RemoveIntegrations;
    impl Plugin for RemoveIntegrations {
        fn name(&self) -> &'static str {
            "RemoveIntegrations"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if phase != Phase::AfterUninstall || plan.update {
                return Ok(());
            }
            let path = r"Software\Microsoft\Windows\CurrentVersion\Run";
            if let Some(run_value) = &plan.manifest.plugins.run_value {
                for hive in [Hive::CurrentUser, Hive::LocalMachine32] {
                    if let Err(source) = cx.registry.remove_value(hive, path, run_value) {
                        warn(
                            cx,
                            phase,
                            self.name(),
                            Error::Remove {
                                hive,
                                path: path.into(),
                                source,
                            },
                        );
                    }
                }
            }
            for protocol in &plan.manifest.plugins.protocols {
                for (hive, path) in [
                    (Hive::CurrentUser, format!(r"Software\Classes\{protocol}")),
                    (Hive::ClassesRoot, protocol.clone()),
                ] {
                    if let Err(source) = cx.registry.remove_tree(hive, &path) {
                        warn(cx, phase, self.name(), Error::Remove { hive, path, source });
                    }
                }
            }
            Ok(())
        }
    }
}

/// Opt-in application data deletion.
pub mod remove_app_data {
    use super::*;
    use crate::detect::{Hive, product_key};
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Cannot resolve app-data path {path}"))]
        Resolve { path: String, source: io::Error },
        #[snafu(display("Cannot remove app-data directory {}", path.display()))]
        Remove { path: PathBuf, source: io::Error },
        #[snafu(display("Cannot remove preferences {hive:?}\\{path}"))]
        Preferences {
            hive: Hive,
            path: String,
            source: io::Error,
        },
    }
    /// Attempts every configured directory, preserving data in update mode.
    pub struct RemoveAppData;
    impl Plugin for RemoveAppData {
        fn name(&self) -> &'static str {
            "RemoveAppData"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if phase != Phase::AfterUninstall || plan.update || !plan.choices.remove_data {
                return Ok(());
            }
            for template in &plan.manifest.plugins.app_data {
                let result = cx
                    .folders
                    .resolve(template)
                    .map_err(|source| Error::Resolve {
                        path: template.clone(),
                        source,
                    })
                    .and_then(|path| {
                        cx.fs
                            .remove_tree(&path)
                            .map_err(|source| Error::Remove { path, source })
                    });
                if let Err(error) = result {
                    warn(cx, phase, self.name(), error);
                }
            }
            let path = product_key(&plan.manifest.product);
            let mut hives = vec![Hive::CurrentUser, plan.choices.scope.into()];
            hives.dedup();
            for hive in hives {
                if let Err(source) = cx.registry.remove_tree(hive, &path) {
                    warn(
                        cx,
                        phase,
                        self.name(),
                        Error::Preferences {
                            hive,
                            path: path.clone(),
                            source,
                        },
                    );
                }
            }
            Ok(())
        }
    }
}

/// Evergreen prerequisite installation.
pub mod webview {
    use super::*;
    use snafu::Snafu;
    #[derive(Debug, Snafu)]
    pub enum Error {
        #[snafu(display("Cannot detect WebView2"))]
        Detect { source: io::Error },
        #[snafu(display("Cannot install WebView2 from {mode:?}"))]
        Install {
            mode: WebViewMode,
            source: io::Error,
        },
    }
    /// Fixed runtimes and updates never detect/download/install Evergreen.
    pub struct WebView2;
    impl Plugin for WebView2 {
        fn name(&self) -> &'static str {
            "WebView2"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            let mode = &plan.manifest.plugins.webview;
            if phase != Phase::BeforeInstall || plan.update || *mode == WebViewMode::Fixed {
                return Ok(());
            }
            if !cx
                .webview
                .installed()
                .map_err(|source| Error::Detect { source })?
            {
                cx.events.emit(Event::Progress {
                    step: StepKind::WebView2,
                    done: 0,
                    total: 0,
                    detail: Detail::None,
                });
                cx.webview.install(mode).map_err(|source| Error::Install {
                    mode: mode.clone(),
                    source,
                })?;
            }
            Ok(())
        }
    }
}
