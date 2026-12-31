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

/// Only an exact endpoint grants ownership. In a
/// protocol-specific proxy list every endpoint must be owned before disabling it.
pub fn proxy_matches(server: &str, patterns: &[String]) -> bool {
    !server.is_empty()
        && server.split(';').all(|entry| {
            let endpoint = entry
                .trim()
                .split_once('=')
                .map_or(entry.trim(), |(_, v)| v.trim());
            patterns
                .iter()
                .any(|p| !p.contains('*') && endpoint.eq_ignore_ascii_case(p))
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
    _identifier: &str,
) -> io::Result<bool> {
    let Some(Value::String(command)) = registry
        .read_key(hive, &format!(r"{path}\shell\open\command"))?
        .and_then(|k| k.get("").cloned())
    else {
        return Ok(false);
    };
    let Some((image, _)) = crate::integration::command_parts(&command) else {
        return Ok(false);
    };
    Ok(
        match (
            registry.canonicalize(image),
            registry.canonicalize(executable),
        ) {
            (Ok(a), Ok(b)) => crate::integration::same_target(&a, &b),
            _ => crate::integration::same_target(image, executable),
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceOwner {
    pub directory: PathBuf,
    pub sid: String,
    pub arp: String,
    pub scope: crate::Scope,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Exclusive,
    Shared,
    Foreign,
    Unknown,
}
pub fn service_owner(command: &str, exe: &Path, owner: &ServiceOwner, acl: &str) -> Ownership {
    let Some((image, args)) = crate::integration::command_parts(command) else {
        return Ownership::Unknown;
    };
    if !crate::integration::same_target(image, exe) {
        return Ownership::Foreign;
    }
    let args = args.trim_start();
    if !args.starts_with("server ") {
        return Ownership::Unknown;
    }
    // SCM may quote the entire argument or only its value. Unquoted
    // values can contain spaces. A quoted " --" is part of the path.
    let mut fields = Vec::new();
    let mut quoted = false;
    let mut begin = 0;
    for (i, c) in args.char_indices() {
        if c == '"' {
            quoted = !quoted
        }
        let tail = args[i..].trim_start();
        if !quoted && c.is_whitespace() && (tail.starts_with("--") || tail.starts_with("\"--")) {
            fields.push(args[begin..i].trim());
            begin = i + c.len_utf8();
        }
    }
    if quoted {
        return Ownership::Unknown;
    }
    fields.push(args[begin..].trim());
    let mut dirs = fields.into_iter().filter_map(|a| {
        let a = a
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(a);
        a.strip_prefix("--nyanpasu-app-dir ")
            .or_else(|| a.strip_prefix("--nyanpasu-app-dir="))
    });
    let Some(dir) = dirs.next() else {
        return Ownership::Unknown;
    };
    if dirs.next().is_some() {
        return Ownership::Unknown;
    }
    let dir = dir.trim();
    let dir = dir
        .strip_prefix('"')
        .and_then(|d| d.strip_suffix('"'))
        .unwrap_or(dir);
    if !crate::integration::same_target(Path::new(dir), &owner.directory) {
        return Ownership::Foreign;
    }
    acl_owner(acl, &owner.sid)
}
pub fn acl_owner(acl: &str, sid: &str) -> Ownership {
    let users = acl
        .lines()
        .map(str::trim)
        .filter(|s| s.starts_with("S-"))
        .collect::<std::collections::BTreeSet<_>>();
    if users.is_empty() {
        Ownership::Unknown
    } else if !users.contains(sid) {
        Ownership::Foreign
    } else if users.len() > 1 {
        Ownership::Shared
    } else {
        Ownership::Exclusive
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    InstallVcRuntime {
        executable: PathBuf,
    },
    RemoveService {
        owner: ServiceOwner,
        name: String,
        executable: PathBuf,
        data_dir: PathBuf,
    },
    RemoveUserPath {
        directory: PathBuf,
    },
    RemoveAutorun {
        hive: Hive,
        value: String,
        executable: PathBuf,
    },
    RemoveProtocol {
        hive: Hive,
        key: String,
        executable: PathBuf,
        identifier: String,
    },
    ResetProxy(SystemProxyOptions),
    RemoveUserData {
        installation: PathBuf,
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
            Self::RemoveProtocol { key, .. } => {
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
                | Self::RemoveAutorun {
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
    fn service_ownership(&mut self, _task: &Task) -> io::Result<Ownership> {
        Ok(Ownership::Exclusive)
    }
    fn service_exists(&mut self, name: &str) -> io::Result<bool>;
    fn remove_service(
        &mut self,
        name: &str,
        executable: &Path,
        data_dir: &Path,
    ) -> io::Result<String>;
    fn proxy(&mut self) -> io::Result<ProxyState>;
    fn set_proxy_flags(&mut self, flags: u32) -> io::Result<()>;
    fn data_root(&mut self, template: &str) -> io::Result<PathBuf> {
        Ok(template.into())
    }
    fn storage_locations(&mut self, _template: &str) -> io::Result<Vec<String>> {
        Ok(vec![])
    }
    fn remove_data(&mut self, template: &str) -> io::Result<()>;
}
pub fn pending(task: &Task, state: &mut dyn State) -> io::Result<bool> {
    match task {
        Task::RemoveService {
            name,
            executable,
            data_dir,
            ..
        } => Ok((state.service_exists(name)?
            || state.exists(executable)?
            || state.exists(data_dir)?)
            && state.service_ownership(task)? == Ownership::Exclusive),
        Task::RemoveAutorun {
            hive,
            value,
            executable,
        } => Ok(state
            .read_key(*hive, RUN)?
            .and_then(|k| crate::detect::string(&k, value))
            .is_some_and(|v| crate::integration::run_owned(&v, executable))),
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
            ..
        } => {
            if !state.service_exists(name)?
                && !state.exists(executable)?
                && !state.exists(data_dir)?
            {
                return Ok("service already removed".into());
            }
            let ownership = state.service_ownership(task)?;
            if ownership == Ownership::Unknown {
                return Err(io::Error::other(
                    "service residue cannot be attributed; cleanup remains pending",
                ));
            }
            if ownership != Ownership::Exclusive {
                return Ok(format!("preserved: {ownership:?} service"));
            }
            return state.remove_service(name, executable, data_dir);
        }
        Task::RemoveUserPath { directory } => {
            crate::integration::remove_user_path(state, &directory.to_string_lossy())?
        }
        Task::RemoveAutorun { hive, value, .. } => {
            if !pending(task, state)? {
                return Ok("preserved: not owned".into());
            }
            let (approved_hive, approved) = if *hive == Hive::LocalMachine32 {
                (Hive::LocalMachine, APPROVED32)
            } else {
                (*hive, APPROVED)
            };
            state.remove_value(approved_hive, approved, value)?;
            state.remove_value(*hive, RUN, value)?;
        }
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

        Task::ResetProxy(options) => {
            let before = state.proxy()?;
            if let Some(flags) = reset_flags(&before, options) {
                state.set_proxy_flags(flags)?;
                return Ok(format!("proxy before={before:?}; flags after={flags}"));
            }
            return Ok(format!("proxy preserved: {before:?}"));
        }
        Task::RemoveUserData {
            installation,
            dirs,
            pointer,
            preferences,
        } => {
            // Complete every read and validate *all* targets before deleting a pointer
            // or any root. A malformed pointer must not become a successful empty probe.
            let mut protected = Vec::new();
            let mut errors = vec![];
            if let Some(pointer) = pointer
                && let Some(raw) = state
                    .read_key(Hive::CurrentUser, &pointer.key)?
                    .as_ref()
                    .and_then(|k| crate::detect::field(k, &pointer.value))
            {
                let Value::String(dir) = raw else {
                    return Ok("preserved: invalid AppDir type".into());
                };
                protected.push(dir.clone());
            }
            let normalize = |state: &mut dyn State, path: &Path| -> io::Result<String> {
                let canonical = match state.canonicalize(path) {
                    Ok(p) => p,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_owned(),
                    Err(e) => return Err(e),
                };
                Ok(format!("{}\\", crate::integration::normalized(&canonical)))
            };
            let install = normalize(state, installation)?;
            let mut roots = vec![];
            let mut skipped = vec![];
            for dir in dirs {
                let portable = dir.replace('\\', "/");
                if !(portable.starts_with("{AppData}/") || portable.starts_with("{LocalAppData}/"))
                {
                    return Ok("preserved: invalid cleanup root".into());
                }
                let path = state.data_root(dir)?;
                let root = normalize(state, &path)?;
                // The default LocalAppData root can also be the installation.
                // Only explicitly configured data subdirectories may be removed.
                if install.starts_with(&root) {
                    skipped.push(dir.as_str());
                } else {
                    roots.push((dir, root));
                }
                // An explicit data subtree can have a sibling config directory.
                // Read the parent pointer without granting parent deletion.
                let parent = portable
                    .rsplit_once('/')
                    .map(|(parent, _)| parent)
                    .filter(|s| s.contains('/'));
                for template in std::iter::once(dir.as_str()).chain(parent) {
                    match state.storage_locations(template) {
                        Ok(paths) => protected.extend(paths),
                        Err(e) => {
                            return Ok(format!(
                                "preserved: cannot read storage-location.yaml: {e}"
                            ));
                        }
                    }
                }
            }
            for target in &protected {
                let path = Path::new(target);
                if target.trim().is_empty()
                    || target.contains(['%', '\0'])
                    || target.split(['\\', '/']).any(|p| p == ".." || p == ".")
                    || (!path.is_absolute()
                        && !(target.as_bytes().get(1) == Some(&b':')
                            && matches!(target.as_bytes().get(2), Some(b'/' | b'\\'))))
                {
                    return Ok("preserved: ambiguous migrated directory".into());
                }
                let normalized = normalize(state, path)?;
                if roots
                    .iter()
                    .any(|(_, root)| normalized.starts_with(root) || root.starts_with(&normalized))
                {
                    return Ok(format!(
                        "preserved: migrated data overlaps {}",
                        path.display()
                    ));
                }
            }
            let notes = [format!(
                "custom directories preserved: {}",
                protected.join(", ")
            )];
            for (dir, _) in roots {
                if let Err(e) = state.remove_data(dir) {
                    errors.push(format!("{dir}: {e}"))
                }
            }
            if errors.is_empty()
                && let Some(pointer) = pointer
            {
                state.remove_value(Hive::CurrentUser, &pointer.key, &pointer.value)?;
            }
            for field in ["", "Installer Language"] {
                if let Err(e) = state.remove_value(Hive::CurrentUser, preferences, field) {
                    errors.push(e.to_string());
                }
            }
            if !errors.is_empty() {
                return Err(io::Error::other(format!(
                    "{}; {}",
                    notes.join("; "),
                    errors.join("; ")
                )));
            }
            if !skipped.is_empty() {
                return Ok(format!(
                    "preserved: installation overlaps {}",
                    skipped.join(", ")
                ));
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
        use strum::IntoEnumIterator;
        for hive in Hive::iter().filter(|h| match h {
            Hive::LocalMachine | Hive::LocalMachine32 => machine,
            Hive::CurrentUser => !machine,
            Hive::ClassesRoot => false,
        }) {
            tasks.push(Task::RemoveAutorun {
                hive,
                value: value.into(),
                executable: executable.into(),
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
    // Obtain short aliases while the executable still exists. The broker
    // rechecks the current command against each exact spelling after commit.
    #[cfg(windows)]
    if !protocols.is_empty()
        && let Some(alias) = crate::windows::short_image(executable)
    {
        let aliases = tasks
            .iter()
            .filter_map(|t| {
                if let Task::RemoveProtocol {
                    hive,
                    key,
                    identifier,
                    ..
                } = t
                {
                    Some(Task::RemoveProtocol {
                        hive: *hive,
                        key: key.clone(),
                        executable: alias.clone(),
                        identifier: identifier.clone(),
                    })
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        tasks.extend(aliases);
    }
    tasks
}
