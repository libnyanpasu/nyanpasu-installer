//! Visual C++ dependency policy; all effects are injected.
use crate::{
    cli::UiMode,
    detect::{Hive, Registry, Value},
    engine::{Context, Phase, Plan, Plugin, PluginError},
    events::{Answer, DependencyKind, DependencyState, Event, Events, Prompt},
    system_state::{BatchOutcome, Task, TaskContext},
};
use nyanpasu_installer_format::vc_runtime::{Architecture, VcRedistMode, Version};
use std::{
    io,
    path::{Path, PathBuf},
};

/// Keeps the acquired file alive until the worker drops the adapter.
pub trait Runtime: Send {
    fn obtain(
        &mut self,
        mode: VcRedistMode,
        architecture: Architecture,
        events: &mut dyn Events,
    ) -> io::Result<PathBuf>;
    fn verify(&mut self, path: &Path) -> io::Result<()>;
}

/// Ported from nyanpasu-windows-dependencies/src/dependency.rs::visual_cpp_runtime.
/// That crate also includes Windows 0.100/WinRT; the static stub uses Win32 0.62.
pub fn detect(
    registry: &mut dyn Registry,
    architecture: Architecture,
) -> io::Result<Option<Version>> {
    let path = format!(
        r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\{}",
        architecture.label()
    );
    let Some(key) = registry.read_key(Hive::LocalMachine32, &path)? else {
        return Ok(None);
    };
    let read = |name: &str| {
        key.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    };
    if read("Installed") != Some(&Value::Dword(1)) {
        return Ok(None);
    }
    let mut parts = [0; 4];
    for (part, name) in parts.iter_mut().zip(["Major", "Minor", "Bld", "Rbld"]) {
        let Some(Value::Dword(value)) = read(name) else {
            return Err(io::Error::other(format!("{path}: missing/invalid {name}")));
        };
        *part = u16::try_from(*value)
            .map_err(|_| io::Error::other(format!("{path}: invalid {name}={value}")))?;
    }
    Ok(Some(Version(parts)))
}

#[derive(Debug, snafu::Snafu)]
pub enum Error {
    #[snafu(display("VC++ runtime {step:?} failed: {source}"))]
    Operation { step: Operation, source: io::Error },
    #[snafu(display("VC++ runtime elevation declined"))]
    ElevationDeclined,
    #[snafu(display("VC++ runtime task failed: {technical}"))]
    Task { technical: String },
    #[snafu(display("VC++ redistributable exited with {code}"))]
    Exit { code: i32 },
    #[snafu(display("VC++ runtime remains below the required version"))]
    StillMissing,
    #[snafu(display("User cancelled after VC++ runtime failure"))]
    Cancelled,
}

/// Failed boundary retained in diagnostics without stringly operation names.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Detect,
    Obtain,
    VerifyMicrosoft,
    ElevatedBatch,
    Redetect,
}

pub struct VcRuntime;
impl Plugin for VcRuntime {
    fn name(&self) -> &'static str {
        "VcRuntime"
    }
    fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
        if phase != Phase::BeforeInstall {
            return Ok(());
        }
        let Some((requirement, mode)) = plan.manifest.plugins.vc_runtime else {
            return Ok(());
        };
        let operation = |step, source| Error::Operation { step, source };
        let log = |cx: &mut Context<'_>, outcome: String| {
            cx.events.emit(Event::SystemTask {
                task: "VcRuntime".into(),
                outcome,
            })
        };
        let state = |cx: &mut Context<'_>, state| {
            cx.events.emit(Event::Dependency {
                kind: DependencyKind::VcRuntime,
                state,
            })
        };
        state(cx, DependencyState::Checking);
        let result = (|| -> Result<(), Error> {
            let before = detect(cx.registry, requirement.architecture)
                .map_err(|e| operation(Operation::Detect, e))?;
            log(
                cx,
                format!("detected={before:?}; minimum={}", requirement.minimum),
            );
            if before.is_some_and(|v| v >= requirement.minimum) {
                state(
                    cx,
                    DependencyState::Satisfied {
                        version: before.map(|v| v.to_string()),
                    },
                );
                log(cx, "skipped: installed runtime satisfies minimum".into());
                return Ok(());
            }
            log(
                cx,
                format!(
                    "source={mode:?}; architecture={}; URL={}",
                    requirement.architecture.label(),
                    requirement.architecture.download_url()
                ),
            );
            let path = cx
                .vc_runtime
                .obtain(mode, requirement.architecture, cx.events)
                .map_err(|e| operation(Operation::Obtain, e))?;
            state(cx, DependencyState::Verifying);
            cx.vc_runtime
                .verify(&path)
                .map_err(|e| operation(Operation::VerifyMicrosoft, e))?;
            state(cx, DependencyState::Installing);
            let task = Task::InstallVcRuntime { executable: path };
            let batch = cx
                .commands
                .tasks(std::slice::from_ref(&task), TaskContext::Elevated);
            // Always re-detect following an attempted install, including failed/declined batches.
            let after = detect(cx.registry, requirement.architecture);
            log(cx, format!("after installation: {after:?}"));
            let batch = batch.map_err(|e| operation(Operation::ElevatedBatch, e))?;
            let BatchOutcome::Completed(batch) = batch else {
                return Err(Error::ElevationDeclined);
            };
            let outcome = batch
                .outcomes
                .into_iter()
                .find(|o| o.task == task)
                .ok_or_else(|| Error::Task {
                    technical: "missing batch result".into(),
                })?;
            log(
                cx,
                format!(
                    "exit={:?}; result={:?}",
                    outcome.vc_exit_code, outcome.result
                ),
            );
            outcome
                .result
                .map_err(|technical| Error::Task { technical })?;
            let code = outcome.vc_exit_code.ok_or_else(|| Error::Task {
                technical: "missing redistributable exit code".into(),
            })?;
            match code {
                0 | 1638 => {}
                3010 => cx.events.emit(Event::RebootRequired),
                _ => return Err(Error::Exit { code }),
            }
            let after = after.map_err(|e| operation(Operation::Redetect, e))?;
            if !after.is_some_and(|v| v >= requirement.minimum) {
                return Err(Error::StillMissing);
            }
            state(
                cx,
                DependencyState::Installed {
                    version: after.map(|v| v.to_string()),
                },
            );
            Ok(())
        })();
        if let Err(error) = result {
            state(cx, DependencyState::Failed);
            cx.events.emit(Event::Warning {
                phase,
                plugin: self.name(),
                technical: error.to_string(),
            });
            if plan.args.ui == UiMode::Interactive
                && cx.prompter.ask(Prompt::VcRuntimeFailed) != Answer::Continue
            {
                return Err(Box::new(Error::Cancelled));
            }
            state(cx, DependencyState::Continued);
            log(
                cx,
                "continuing without required VC++ runtime; some cores and service may not start"
                    .into(),
            );
        }
        Ok(())
    }
}
