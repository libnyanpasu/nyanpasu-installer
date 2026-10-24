//! Typed system cleanup and ownership policy shared by local and delegated tasks.
use crate::detect::{Hive, Registry, Value};
use nyanpasu_installer_format::manifest::{DirPointer, SystemProxyOptions};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

pub const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const APPROVED: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const APPROVED32: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32";
pub const DIRECT: u32 = 1;
pub const PROXY: u32 = 2;
pub const PAC: u32 = 4;
pub const AUTO_DETECT: u32 = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyState {
    pub flags: u32,
    pub server: String,
    pub pac_url: String,
}

/// Only an exact endpoint or a numeric port wildcard grants ownership. In a
/// protocol-specific proxy list every endpoint must be owned before disabling it.
pub fn proxy_matches(server: &str, patterns: &[String]) -> bool {
    !server.is_empty()
        && server.split(';').all(|entry| {
            let endpoint = entry
                .trim()
                .split_once('=')
                .map_or(entry.trim(), |(_, v)| v.trim());
            patterns.iter().any(|pattern| {
                if let Some(host) = pattern.strip_suffix(":*") {
                    endpoint.rsplit_once(':').is_some_and(|(h, port)| {
                        h.eq_ignore_ascii_case(host) && port.parse::<u16>().is_ok_and(|p| p != 0)
                    })
                } else {
                    endpoint.eq_ignore_ascii_case(pattern)
                }
            })
        })
}

pub fn reset_flags(state: &ProxyState, options: &SystemProxyOptions) -> Option<u32> {
    let proxy = state.flags & PROXY != 0;
    let pac = state.flags & PAC != 0;
    // Never disable a foreign PAC configuration even if the static proxy is ours.
    let owns_pac = !state.pac_url.is_empty()
        && options
            .pac_url_prefixes
            .iter()
            .any(|p| !p.is_empty() && state.pac_url.starts_with(p));
    if (proxy || pac)
        && (!proxy || proxy_matches(&state.server, &options.servers))
        && (!pac || owns_pac)
    {
        Some(DIRECT | (state.flags & AUTO_DETECT))
    } else {
        None
    }
}

pub fn protocol_owned(
    registry: &mut dyn State,
    hive: Hive,
    path: &str,
    executable: &Path,
    identifier: &str,
) -> io::Result<bool> {
    if registry
        .read_key(hive, path)?
        .and_then(|k| k.get("").cloned())
        == Some(Value::String(format!("URL:{identifier}")))
    {
        return Ok(true);
    }
    let Some(Value::String(command)) = registry
        .read_key(hive, &format!(r"{path}\shell\open\command"))?
        .and_then(|k| k.get("").cloned())
    else {
        return Ok(false);
    };
    let command = command.trim_start();
    let target = if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"').map(|(target, _)| target)
    } else {
        command.split_whitespace().next()
    };
    let normalize = |s: &str| {
        s.replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .to_lowercase()
    };
    Ok(target.is_some_and(|target| {
        match (
            registry.canonicalize(Path::new(target)),
            registry.canonicalize(executable),
        ) {
            (Ok(target), Ok(executable)) => {
                normalize(&target.to_string_lossy()) == normalize(&executable.to_string_lossy())
            }
            _ => normalize(target) == normalize(&executable.to_string_lossy()),
        }
    }))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    InstallVcRuntime {
        executable: PathBuf,
    },
    RemoveService {
        name: String,
        executable: PathBuf,
        data_dir: PathBuf,
    },
    RemoveValue {
        hive: Hive,
        key: String,
        value: String,
    },
    RemoveProtocol {
        hive: Hive,
        key: String,
        executable: PathBuf,
        identifier: String,
    },
    /// Ownership was established before uninstall removed the executable.
    RemoveOwnedProtocol {
        hive: Hive,
        key: String,
    },
    ResetProxy(SystemProxyOptions),
    RemoveUserData {
        dirs: Vec<String>,
        pointer: Option<DirPointer>,
        preferences: String,
    },
}
impl Task {
    /// Compact concrete item names for the localized continuation prompt.
    pub fn label(&self) -> String {
        match self {
            Self::RemoveService { name, .. } => name.clone(),
            Self::RemoveValue { key, value, .. } => {
                format!("HKLM\\{}: {value}", key.rsplit('\\').next().unwrap_or(key))
            }
            Self::RemoveProtocol { key, .. } | Self::RemoveOwnedProtocol { key, .. } => {
                format!("HKLM\\{key}")
            }
            _ => format!("{self:?}"),
        }
    }

    pub fn privileged(&self) -> bool {
        matches!(
            self,
            Self::InstallVcRuntime { .. }
                | Self::RemoveService { .. }
                | Self::RemoveValue {
                    hive: Hive::LocalMachine | Hive::LocalMachine32,
                    ..
                }
                | Self::RemoveOwnedProtocol {
                    hive: Hive::LocalMachine | Hive::LocalMachine32,
                    ..
                }
                | Self::RemoveProtocol {
                    hive: Hive::LocalMachine | Hive::LocalMachine32,
                    ..
                }
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskContext {
    Elevated,
    User,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatch {
    Local,
    Elevate,
    Unelevate,
}
pub fn dispatch(context: TaskContext, elevated: bool, user_token: bool) -> Dispatch {
    match (context, elevated, user_token) {
        (TaskContext::Elevated, false, _) => Dispatch::Elevate,
        (TaskContext::User, true, true) => Dispatch::Unelevate,
        _ => Dispatch::Local,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOutcome {
    pub task: Task,
    pub result: Result<String, String>,
    #[serde(default)]
    pub vc_exit_code: Option<i32>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchResult {
    pub exit_code: i32,
    pub outcomes: Vec<TaskOutcome>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchOutcome {
    Completed(BatchResult),
    Declined,
}

/// Native effects consumed by cleanup policy. Fakes never access the real proxy,
/// services or shared registry keys.
pub trait State: Registry {
    /// Verify Microsoft Authenticode again in the elevated process before execution.
    fn install_vc_runtime(&mut self, executable: &Path) -> io::Result<i32>;
    /// Resolve an existing path through filesystem aliases, including Windows 8.3 names.
    fn canonicalize(&mut self, path: &Path) -> io::Result<PathBuf>;
    fn exists(&mut self, path: &Path) -> io::Result<bool>;
    fn service_exists(&mut self, name: &str) -> io::Result<bool>;
    fn remove_service(
        &mut self,
        name: &str,
        executable: &Path,
        data_dir: &Path,
    ) -> io::Result<String>;
    fn proxy(&mut self) -> io::Result<ProxyState>;
    fn set_proxy_flags(&mut self, flags: u32) -> io::Result<()>;
    fn remove_data(&mut self, template: &str) -> io::Result<()>;
}
pub fn pending(task: &Task, state: &mut dyn State) -> io::Result<bool> {
    match task {
        Task::RemoveService {
            name,
            executable,
            data_dir,
        } => Ok(state.service_exists(name)?
            || state.exists(executable)?
            || state.exists(data_dir)?),
        Task::RemoveValue { hive, key, value } => Ok(state
            .read_key(*hive, key)?
            .is_some_and(|k| k.keys().any(|k| k.eq_ignore_ascii_case(value)))),
        Task::RemoveProtocol {
            hive,
            key,
            executable,
            identifier,
        } => protocol_owned(state, *hive, key, executable, identifier),
        _ => Ok(true),
    }
}
pub fn execute(task: &Task, state: &mut dyn State) -> io::Result<String> {
    match task {
        Task::InstallVcRuntime { .. } => {
            return Err(io::Error::other(
                "runtime task requires typed batch execution",
            ));
        }
        Task::RemoveService {
            name,
            executable,
            data_dir,
        } => return state.remove_service(name, executable, data_dir),
        Task::RemoveValue { hive, key, value } => state.remove_value(*hive, key, value)?,
        Task::RemoveProtocol {
            hive,
            key,
            executable,
            identifier,
        } => {
            if !protocol_owned(state, *hive, key, executable, identifier)? {
                return Ok("preserved: not owned".into());
            }
            state.remove_tree(*hive, key)?;
        }
        Task::RemoveOwnedProtocol { hive, key } => state.remove_tree(*hive, key)?,
        Task::ResetProxy(options) => {
            let before = state.proxy()?;
            if let Some(flags) = reset_flags(&before, options) {
                state.set_proxy_flags(flags)?;
                return Ok(format!("proxy before={before:?}; flags after={flags}"));
            }
            return Ok(format!("proxy preserved: {before:?}"));
        }
        Task::RemoveUserData {
            dirs,
            pointer,
            preferences,
        } => {
            let mut notes = vec![];
            let mut errors = vec![];
            if let Some(pointer) = pointer {
                match state.read_key(Hive::CurrentUser, &pointer.key) {
                    Ok(key) => notes.push(format!(
                        "custom directory preserved: {:?}",
                        key.and_then(|k| k.get(&pointer.value).cloned())
                    )),
                    Err(e) => errors.push(e.to_string()),
                }
                if let Err(e) = state.remove_tree(Hive::CurrentUser, &pointer.key) {
                    errors.push(e.to_string());
                }
            }
            for dir in dirs {
                if let Err(e) = state.remove_data(dir) {
                    errors.push(format!("{dir}: {e}"));
                }
            }
            if let Err(e) = state.remove_tree(Hive::CurrentUser, preferences) {
                errors.push(e.to_string());
            }
            if !errors.is_empty() {
                return Err(io::Error::other(format!(
                    "{}; {}",
                    notes.join("; "),
                    errors.join("; ")
                )));
            }
            return Ok(notes.join("; "));
        }
    }
    Ok("removed".into())
}
pub fn execute_batch(tasks: &[Task], state: &mut dyn State) -> BatchResult {
    let outcomes: Vec<_> = tasks
        .iter()
        .map(|task| {
            if let Task::InstallVcRuntime { executable } = task {
                let result = state.install_vc_runtime(executable);
                return TaskOutcome {
                    task: task.clone(),
                    vc_exit_code: result.as_ref().ok().copied(),
                    result: result
                        .map(|code| format!("redistributable exit {code}"))
                        .map_err(|e| e.to_string()),
                };
            }
            TaskOutcome {
                task: task.clone(),
                vc_exit_code: None,
                result: execute(task, state).map_err(|e| e.to_string()),
            }
        })
        .collect();
    BatchResult {
        exit_code: i32::from(outcomes.iter().any(|o| o.result.is_err())),
        outcomes,
    }
}

/// Machine tasks are collected before deleting files; ownership is checked again
/// in the elevated child to avoid deleting a protocol replaced in the meantime.
pub fn integration_tasks(
    run_value: Option<&str>,
    protocols: &[String],
    executable: &Path,
    identifier: &str,
    machine: bool,
) -> Vec<Task> {
    let mut tasks = vec![];
    if let Some(value) = run_value {
        for (hive, key) in if machine {
            [
                (Hive::LocalMachine32, RUN),
                (Hive::LocalMachine, APPROVED32),
            ]
        } else {
            [(Hive::CurrentUser, RUN), (Hive::CurrentUser, APPROVED)]
        } {
            tasks.push(Task::RemoveValue {
                hive,
                key: key.into(),
                value: value.into(),
            });
        }
    }
    for protocol in protocols {
        tasks.push(Task::RemoveProtocol {
            hive: if machine {
                Hive::LocalMachine
            } else {
                Hive::CurrentUser
            },
            key: format!(r"Software\Classes\{protocol}"),
            executable: executable.into(),
            identifier: identifier.into(),
        });
    }
    tasks
}
