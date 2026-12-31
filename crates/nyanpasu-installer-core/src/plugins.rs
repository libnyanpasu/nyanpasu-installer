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
    engine::{Context, Hook, Phase, Plan, PluginError},
    events::{Answer, Detail, Event, Events, Prompt, StepKind},
    model::{Scope, WebViewMode},
};

/// Process operations must enforce scope: CurrentUser means current user session only.
pub trait Processes: Send {
    fn select_instance(&mut self, _directory: &Path) {}
    fn preserve_running(&mut self, _names: &[String]) {}
    fn graceful_stop(
        &mut self,
        names: &[String],
        scope: Scope,
        timeout: Duration,
    ) -> io::Result<bool>;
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
    fn authorize_cleanup(
        &mut self,
        tasks: Vec<crate::system_state::Task>,
    ) -> io::Result<Box<dyn AuthorizedCleanup>> {
        Ok(Box::new(LocalCleanup(tasks)))
    }
    /// Read-only detection must precede any UAC request.
    fn may_stop_service(&mut self, _task: &crate::system_state::Task) -> io::Result<bool> {
        Ok(true)
    }
    fn task_pending(&mut self, task: &crate::system_state::Task) -> io::Result<bool>;
    fn tasks(
        &mut self,
        tasks: &[crate::system_state::Task],
        context: crate::system_state::TaskContext,
    ) -> io::Result<crate::system_state::BatchOutcome>;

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
    fn installed(&mut self) -> io::Result<Option<String>>;
    fn obtain(&mut self, mode: &WebViewMode, events: &mut dyn Events) -> io::Result<PathBuf>;
    fn install(&mut self, path: &Path, events: &mut dyn Events) -> io::Result<()>;
}

/// Standard plugin registration order; all product-specific values come from Plan.
pub fn builtins() -> Vec<Box<dyn Hook>> {
    vec![
        Box::new(graceful_stop::GracefulStop),
        Box::new(stop_core::StopCoreViaService),
        Box::new(stop_processes::StopProcesses),
        Box::new(reset_proxy::ResetSystemProxy),
        Box::new(remove_service::RemoveService),
        Box::new(remove_integrations::RemoveIntegrations),
        Box::new(remove_app_data::RemoveAppData),
        Box::new(webview::WebView2),
        Box::new(crate::vc_runtime::VcRuntime),
    ]
}

fn service_owner(plan: &Plan, cx: &Context<'_>) -> crate::system_state::ServiceOwner {
    crate::system_state::ServiceOwner {
        directory: plan.choices.directory.clone(),
        scope: plan.choices.scope,
        sid: cx
            .registry
            .interactive_account()
            .or_else(|_| cx.registry.account())
            .unwrap_or_default(),
        arp: crate::detect::uninstall_key(&plan.manifest.product),
    }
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
    impl Hook for StopCoreViaService {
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
                    let task = crate::system_state::Task::RemoveService {
                        name: service.name.clone(),
                        executable: path.clone(),
                        data_dir: cx.folders.resolve(&service.data_dir).map_err(|source| {
                            Error::Resolve {
                                path: service.data_dir.clone(),
                                source,
                            }
                        })?,
                        owner: service_owner(plan, cx),
                    };
                    if !cx
                        .commands
                        .may_stop_service(&task)
                        .map_err(|source| Error::Stop {
                            path: path.clone(),
                            source,
                        })?
                    {
                        return Ok(());
                    }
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
    impl Hook for StopProcesses {
        fn name(&self) -> &'static str {
            "StopProcesses"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if !matches!(phase, Phase::StopApp | Phase::BeforeUninstall) {
                return Ok(());
            }
            let directory = &plan.choices.directory;
            cx.processes.select_instance(directory);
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
            let keep = &plan.manifest.plugins.preserve_running;
            cx.processes.preserve_running(keep);
            names.retain(|n| !keep.iter().any(|k| k.eq_ignore_ascii_case(n)));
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

/// Graceful session-end handshake before Restart Manager or termination.
pub mod graceful_stop {
    use super::*;
    pub struct GracefulStop;
    impl Hook for GracefulStop {
        fn name(&self) -> &'static str {
            "GracefulStop"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if matches!(phase, Phase::StopApp | Phase::BeforeUninstall)
                && !plan.manifest.plugins.graceful.is_empty()
            {
                cx.processes.select_instance(&plan.choices.directory);
                let graceful = plan
                    .manifest
                    .plugins
                    .graceful
                    .iter()
                    .filter(|n| {
                        !plan
                            .manifest
                            .plugins
                            .preserve_running
                            .iter()
                            .any(|k| k.eq_ignore_ascii_case(n))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let result = cx.processes.graceful_stop(
                    &graceful,
                    plan.choices.scope,
                    Duration::from_millis(plan.manifest.plugins.graceful_timeout_ms),
                );
                match result {
                    Ok(true) => cx.events.emit(Event::SystemTask {
                        task: self.name().into(),
                        outcome: "session-end handshake completed".into(),
                    }),
                    Ok(false) => warn(
                        cx,
                        phase,
                        self.name(),
                        "graceful timeout; continuing with Restart Manager",
                    ),
                    Err(e) => warn(cx, phase, self.name(), e),
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn run_tasks(
    cx: &mut Context<'_>,
    phase: Phase,
    plugin: &'static str,
    tasks: &[crate::system_state::Task],
    context: crate::system_state::TaskContext,
) -> Result<bool, PluginError> {
    use crate::system_state::BatchOutcome;
    if tasks.is_empty() {
        return Ok(true);
    }
    match cx.commands.tasks(tasks, context) {
        Ok(BatchOutcome::Declined) => Ok(false),
        Ok(BatchOutcome::Completed(batch)) => {
            let mut failed =
                batch.exit_code != 0 || !batch.outcomes.iter().map(|o| &o.task).eq(tasks);
            for outcome in batch.outcomes {
                match outcome.result {
                    Ok(result) if result.starts_with("preserved:") => {
                        warn(cx, phase, plugin, result)
                    }
                    Ok(result) => cx.events.emit(Event::SystemTask {
                        task: format!("{:?}", outcome.task),
                        outcome: result,
                    }),
                    Err(e) => {
                        failed = true;
                        warn(cx, phase, plugin, format!("left {:?}: {e}", outcome.task))
                    }
                }
            }
            if failed {
                return Err(io::Error::other("cleanup incomplete; retry uninstall").into());
            }
            Ok(true)
        }
        Err(e) => {
            warn(cx, phase, plugin, format!("left {tasks:?}: {e}"));
            Err(e.into())
        }
    }
}

/// Dropping the permit aborts the waiting broker without executing any task.
pub trait AuthorizedCleanup: Send {
    fn commit(
        self: Box<Self>,
        cx: &mut Context<'_>,
        completed: &mut Vec<crate::system_state::Task>,
    ) -> Result<(), PluginError>;
}
pub(crate) struct LocalCleanup(pub Vec<crate::system_state::Task>);
impl AuthorizedCleanup for LocalCleanup {
    fn commit(
        self: Box<Self>,
        cx: &mut Context<'_>,
        completed: &mut Vec<crate::system_state::Task>,
    ) -> Result<(), PluginError> {
        let mut failed = false;
        for task in self.0 {
            match run_tasks(
                cx,
                Phase::AfterUninstall,
                "PrivilegedTeardown",
                std::slice::from_ref(&task),
                crate::system_state::TaskContext::Elevated,
            ) {
                Ok(true) => completed.push(task),
                Ok(false) => return Err(io::Error::other("elevation declined").into()),
                Err(_) => failed = true,
            }
        }
        if failed {
            return Err(io::Error::other("privileged cleanup incomplete").into());
        }
        Ok(())
    }
}
pub mod remove_service {
    use super::*;
    use crate::system_state::{Task, integration_tasks};
    pub struct RemoveService;
    impl Hook for RemoveService {
        fn name(&self) -> &'static str {
            "PrivilegedTeardown"
        }
        fn prepare_uninstall(
            &self,
            plan: &Plan,
            cx: &mut Context<'_>,
            scratch: &mut crate::engine::UninstallScratch,
        ) -> Result<(), PluginError> {
            if plan.update {
                return Ok(());
            }
            let opt = &plan.manifest.plugins;
            let mut tasks = vec![];
            if let Some(s) = &opt.service {
                let task = Task::RemoveService {
                    owner: service_owner(plan, cx),
                    name: s.name.clone(),
                    executable: cx.folders.resolve(&s.path)?,
                    data_dir: cx.folders.resolve(&s.data_dir)?,
                };
                scratch.service = Some(task.clone());
                if cx.commands.task_pending(&task)? {
                    tasks.push(task)
                } else {
                    warn(
                        cx,
                        Phase::BeforeUninstall,
                        self.name(),
                        "no exclusive service ownership; preserving shared, unknown or foreign state",
                    );
                }
            }
            for task in integration_tasks(
                opt.run_value.as_deref(),
                &opt.protocols,
                &plan.installed_image(),
                &plan.manifest.product.identifier,
                true,
            ) {
                if cx.commands.task_pending(&task)? {
                    tasks.push(task)
                }
            }
            if !tasks.is_empty() {
                scratch.machine = tasks;
            }
            Ok(())
        }
    }
}
pub mod reset_proxy {
    use super::*;
    use crate::system_state::{Task, TaskContext};
    pub struct ResetSystemProxy;
    impl Hook for ResetSystemProxy {
        fn name(&self) -> &'static str {
            "ResetSystemProxy"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            let options = &plan.manifest.plugins.system_proxy;
            if phase == Phase::AfterUninstall
                && !plan.update
                && (!options.servers.is_empty() || !options.pac_url_prefixes.is_empty())
            {
                run_tasks(
                    cx,
                    phase,
                    self.name(),
                    &[Task::ResetProxy(options.clone())],
                    TaskContext::User,
                )?;
            }
            Ok(())
        }
    }
}

pub mod remove_integrations {
    use super::*;
    use crate::system_state::{Task, integration_tasks};
    pub struct RemoveIntegrations;
    impl Hook for RemoveIntegrations {
        fn name(&self) -> &'static str {
            "RemoveIntegrations"
        }
        fn prepare_uninstall(
            &self,
            plan: &Plan,
            _cx: &mut Context<'_>,
            scratch: &mut crate::engine::UninstallScratch,
        ) -> Result<(), PluginError> {
            if plan.update {
                return Ok(());
            }
            let opt = &plan.manifest.plugins;
            let mut tasks = integration_tasks(
                opt.run_value.as_deref(),
                &opt.protocols,
                &plan.installed_image(),
                &plan.manifest.product.identifier,
                false,
            );
            if opt.cli_path && plan.choices.scope == Scope::AllUsers {
                tasks.push(Task::RemoveUserPath {
                    directory: plan.choices.directory.clone(),
                });
            }
            scratch.user = tasks;
            Ok(())
        }
    }
}

pub mod remove_app_data {
    use super::*;
    use crate::system_state::{Task, TaskContext};
    pub struct RemoveAppData;
    impl Hook for RemoveAppData {
        fn name(&self) -> &'static str {
            "RemoveAppData"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            if phase == Phase::AfterUninstall && !plan.update && plan.choices.remove_data {
                let other = if plan.choices.scope == Scope::CurrentUser {
                    Scope::AllUsers
                } else {
                    Scope::CurrentUser
                };
                let key = crate::detect::uninstall_key(&plan.manifest.product);
                let shared = match other {
                    Scope::CurrentUser => cx.registry.interactive_key(&key)?,
                    Scope::AllUsers => cx.registry.read_key(other.into(), &key)?,
                };
                if shared.is_some() {
                    warn(
                        cx,
                        phase,
                        self.name(),
                        "shared application data preserved for other installation",
                    );
                    return Ok(());
                }
                run_tasks(
                    cx,
                    phase,
                    self.name(),
                    &[Task::RemoveUserData {
                        installation: plan.choices.directory.clone(),
                        dirs: plan.manifest.plugins.app_data.clone(),
                        pointer: plan.manifest.plugins.dir_pointer.clone(),
                        preferences: crate::detect::product_key(&plan.manifest.product),
                    }],
                    TaskContext::User,
                )?;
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
        #[snafu(display("WebView2 is missing. Run setup to repair it before updating."))]
        RepairRequired,
        #[snafu(display("Cannot install WebView2 from {mode:?}"))]
        Install {
            mode: WebViewMode,
            source: io::Error,
        },
    }
    /// Updates verify Evergreen without downloading it.
    pub struct WebView2;
    impl Hook for WebView2 {
        fn name(&self) -> &'static str {
            "WebView2"
        }
        fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            let mode = &plan.manifest.plugins.webview;
            if phase != Phase::BeforeInstall
                || matches!(mode, WebViewMode::Fixed | WebViewMode::None)
            {
                return Ok(());
            }
            use crate::events::{DependencyKind, DependencyState};
            let state = |cx: &mut Context<'_>, state| {
                cx.events.emit(Event::Dependency {
                    kind: DependencyKind::WebView2,
                    state,
                })
            };
            state(cx, DependencyState::Checking);
            let result = (|| -> Result<(), Error> {
                if let Some(version) = cx
                    .webview
                    .installed()
                    .map_err(|source| Error::Detect { source })?
                {
                    state(
                        cx,
                        DependencyState::Satisfied {
                            version: Some(version),
                        },
                    );
                } else {
                    if plan.update {
                        return Err(Error::RepairRequired);
                    }
                    let path =
                        cx.webview
                            .obtain(mode, cx.events)
                            .map_err(|source| Error::Install {
                                mode: mode.clone(),
                                source,
                            })?;
                    cx.webview
                        .install(&path, cx.events)
                        .map_err(|source| Error::Install {
                            mode: mode.clone(),
                            source,
                        })?;
                    let version = cx
                        .webview
                        .installed()
                        .map_err(|source| Error::Detect { source })?;
                    if version.is_none() {
                        return Err(Error::Detect {
                            source: io::Error::other("WebView2 still absent after bootstrapper"),
                        });
                    }
                    state(cx, DependencyState::Installed { version });
                }
                Ok(())
            })();
            if result.is_err() {
                state(cx, DependencyState::Failed);
            }
            result?;
            Ok(())
        }
    }
}
