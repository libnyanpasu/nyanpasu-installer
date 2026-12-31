//! WinINet/SCM effects and same-executable task dispatch. No shell scripts.
use super::{KnownFolders, WindowsCommands, WindowsFs, WindowsRegistry, commands, wide};
use crate::{
    detect::{Hive, Key, Registry},
    plugins::{Commands, Folders, RunAs},
    system_state::{
        self, BatchOutcome, BatchResult, Dispatch, Ownership, ProxyState, State, Task, TaskContext,
    },
    transaction::Fs,
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE,
            ERROR_SERVICE_NOT_ACTIVE, GlobalFree, HGLOBAL,
        },
        Networking::WinInet::*,
        System::Services::*,
    },
    core::PCWSTR,
};

fn parse_storage(bytes: &[u8]) -> io::Result<Vec<String>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Storage {
        version: u32,
        config: Option<String>,
        data: Option<String>,
    }
    let storage: Storage = serde_yaml_ng::from_slice(bytes).map_err(io::Error::other)?;
    if storage.config.is_none() && storage.data.is_none() {
        return Err(io::Error::other("empty storage pointer"));
    }
    if storage.version != 1 {
        return Err(io::Error::other("unknown storage version"));
    }
    Ok(storage.config.into_iter().chain(storage.data).collect())
}
pub struct WindowsState;
impl Registry for WindowsState {
    fn compare_write(
        &mut self,
        c: crate::detect::Change<'_>,
    ) -> io::Result<crate::detect::Mutation> {
        WindowsRegistry.compare_write(c)
    }
    fn notify_environment(&mut self) {
        WindowsRegistry.notify_environment()
    }
    fn set_value(
        &mut self,
        hive: Hive,
        path: &str,
        name: &str,
        value: &crate::detect::Value,
    ) -> io::Result<()> {
        WindowsRegistry.set_value(hive, path, name, value)
    }
    fn read_key(&mut self, hive: Hive, path: &str) -> io::Result<Option<Key>> {
        WindowsRegistry.read_key(hive, path)
    }
    fn write_key(&mut self, hive: Hive, path: &str, key: Option<&Key>) -> io::Result<()> {
        WindowsRegistry.write_key(hive, path, key)
    }
    fn remove_value(&mut self, hive: Hive, path: &str, name: &str) -> io::Result<()> {
        WindowsRegistry.remove_value(hive, path, name)
    }
    fn remove_tree(&mut self, hive: Hive, path: &str) -> io::Result<()> {
        WindowsRegistry.remove_tree(hive, path)
    }
}
struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}
fn open_service(name: &str, access: u32) -> io::Result<Option<ServiceHandle>> {
    unsafe {
        let manager = ServiceHandle(
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
                .map_err(super::os_error)?,
        );
        match OpenServiceW(manager.0, PCWSTR(wide(name).as_ptr()), access) {
            Ok(handle) => Ok(Some(ServiceHandle(handle))),
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
            Err(e) => Err(super::os_error(e)),
        }
    }
}
fn service_command(name: &str) -> io::Result<Option<String>> {
    let Some(svc) = open_service(name, SERVICE_QUERY_CONFIG)? else {
        return Ok(None);
    };
    let mut needed = 0;
    let mut buffer = vec![0usize; 1024];
    let data = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    unsafe {
        QueryServiceConfigW(
            svc.0,
            Some(data),
            std::mem::size_of_val(buffer.as_slice()) as u32,
            &mut needed,
        )
        .map_err(super::os_error)?;
        let command = (*data)
            .lpBinaryPathName
            .to_string()
            .map_err(io::Error::other)?;
        Ok(Some(command))
    }
}
// Keep the ownership proof in place while any executable or other file
// could still be locked. A retry after SCM deletion must recheck this ACL.
fn remove_service_data(root: &Path) -> io::Result<()> {
    let mut fs = WindowsFs::default();
    let config = root.join("config");
    let acl = config.join("acl.list");
    for dir in [root, config.as_path()] {
        for child in fs.children(dir)? {
            WindowsFs::reject_reparse(&child)?;
            if crate::integration::same_target(&child, &config)
                || crate::integration::same_target(&child, &acl)
            {
                continue;
            }
            if child.is_dir() {
                fs.remove_tree(&child)?
            } else {
                fs.remove_file(&child)?
            }
        }
    }
    fs.remove_file(&acl)?;
    fs.remove_empty_dir(&config)?;
    fs.remove_empty_dir(root)?;
    if root.try_exists()? {
        return Err(io::Error::other("service data directory still in use"));
    }
    Ok(())
}
fn scm_remove(name: &str) -> io::Result<()> {
    let Some(service) = open_service(name, SERVICE_STOP | SERVICE_QUERY_STATUS | 0x10000)? else {
        return Ok(());
    };
    unsafe {
        let mut status = SERVICE_STATUS::default();
        if let Err(e) = ControlService(service.0, SERVICE_CONTROL_STOP, &mut status)
            && e.code() != ERROR_SERVICE_NOT_ACTIVE.to_hresult()
        {
            return Err(io::Error::other(e));
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            QueryServiceStatus(service.0, &mut status).map_err(io::Error::other)?;
            if status.dwCurrentState == SERVICE_STOPPED {
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("service {name} did not stop"),
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Err(e) = DeleteService(service.0)
            && e.code() != ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult()
        {
            return Err(io::Error::other(e));
        }
    }
    Ok(())
}
impl State for WindowsState {
    fn install_vc_runtime(&mut self, executable: &Path) -> io::Result<i32> {
        super::vc_runtime::install(executable)
    }
    fn canonicalize(&mut self, path: &Path) -> io::Result<PathBuf> {
        WindowsFs::default().normalize(path)
    }
    fn exists(&mut self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }
    fn service_ownership(&mut self, task: &Task) -> io::Result<Ownership> {
        let Task::RemoveService {
            owner,
            name,
            executable,
            data_dir,
        } = task
        else {
            return Ok(Ownership::Unknown);
        };
        if owner.sid.is_empty()
            || commands::shell_user_sid().or_else(|_| commands::current_sid())? != owner.sid
        {
            return Ok(Ownership::Unknown);
        }
        let user = super::registry::user_key(&owner.sid, &owner.arp)?;
        let machine = self.read_key(Hive::LocalMachine, &owner.arp)?;
        let (current, other) = if owner.scope == crate::Scope::AllUsers {
            (machine, user)
        } else {
            (user, machine)
        };
        let location = |k: &Key| {
            crate::detect::string(k, "InstallLocation").map(|s| PathBuf::from(s.trim_matches('"')))
        };
        if other.as_ref().and_then(location).is_some_and(|d| {
            d.join("uninstall.exe").is_file() || d.join(crate::transaction::RECORD_NAME).is_file()
        }) {
            return Ok(Ownership::Shared);
        }
        if current
            .as_ref()
            .and_then(location)
            .is_none_or(|p| !crate::integration::same_target(&p, &owner.directory))
        {
            return Ok(Ownership::Unknown);
        }
        let acl = data_dir.join("config/acl.list");
        WindowsFs::reject_reparse(&acl)?;
        if !acl.try_exists()? {
            return Ok(Ownership::Unknown);
        }
        let acl = std::fs::read_to_string(acl)?;
        Ok(match service_command(name)? {
            Some(command) => system_state::service_owner(&command, executable, owner, &acl),
            None => system_state::acl_owner(&acl, &owner.sid),
        })
    }
    fn service_exists(&mut self, name: &str) -> io::Result<bool> {
        Ok(open_service(name, SERVICE_QUERY_STATUS)?.is_some())
    }
    fn remove_service(
        &mut self,
        name: &str,
        executable: &Path,
        data_dir: &Path,
    ) -> io::Result<String> {
        WindowsFs::reject_reparse(executable)?;
        WindowsFs::reject_reparse(data_dir)?;
        let command = service_command(name)?;
        if command
            .as_ref()
            .is_some_and(|c| !crate::integration::run_owned(c, executable))
        {
            return Ok("preserved foreign service".into());
        }
        let command = if command.is_some() && executable.try_exists()? {
            // Always reconcile SCM afterwards: even a successful command can leave
            // a service marked for deletion until the last process handle closes.
            match WindowsCommands.run(executable, &["uninstall"], RunAs::Current) {
                Ok(code) => format!("uninstall exit {code}"),
                Err(e) => format!("uninstall failed: {e}; SCM fallback"),
            }
        } else {
            "executable missing; SCM fallback".into()
        };
        scm_remove(name)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.service_exists(name)? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("service {name} still registered"),
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        remove_service_data(data_dir)?;
        Ok(format!(
            "{command}; service stopped/deleted; data directory removed"
        ))
    }
    fn proxy(&mut self) -> io::Result<ProxyState> {
        let mut options = [
            INTERNET_PER_CONN_FLAGS,
            INTERNET_PER_CONN_PROXY_SERVER,
            INTERNET_PER_CONN_AUTOCONFIG_URL,
        ]
        .map(|dw_option| INTERNET_PER_CONN_OPTIONW {
            dwOption: dw_option,
            ..Default::default()
        });
        let mut list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            dwOptionCount: options.len() as u32,
            pOptions: options.as_mut_ptr(),
            ..Default::default()
        };
        let mut size = list.dwSize;
        unsafe {
            InternetQueryOptionW(
                None,
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                Some(std::ptr::from_mut(&mut list).cast()),
                &mut size,
            )
            .map_err(io::Error::other)?;
            let read = |index: usize| {
                let ptr = options[index].Value.pszValue;
                let result = if ptr.is_null() {
                    Ok(String::new())
                } else {
                    ptr.to_string().map_err(io::Error::other)
                };
                if !ptr.is_null() {
                    let _ = GlobalFree(Some(HGLOBAL(ptr.0.cast())));
                }
                result
            };
            let server = read(1);
            let pac_url = read(2);
            Ok(ProxyState {
                flags: options[0].Value.dwValue,
                server: server?,
                pac_url: pac_url?,
            })
        }
    }
    fn set_proxy_flags(&mut self, flags: u32) -> io::Result<()> {
        let mut option = INTERNET_PER_CONN_OPTIONW {
            dwOption: INTERNET_PER_CONN_FLAGS,
            Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags },
        };
        let list = INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            dwOptionCount: 1,
            pOptions: &mut option,
            ..Default::default()
        };
        unsafe {
            InternetSetOptionW(
                None,
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                Some(std::ptr::from_ref(&list).cast()),
                list.dwSize,
            )
            .map_err(io::Error::other)?;
            for option in [
                INTERNET_OPTION_SETTINGS_CHANGED,
                INTERNET_OPTION_PROXY_SETTINGS_CHANGED,
                INTERNET_OPTION_REFRESH,
            ] {
                InternetSetOptionW(None, option, None, 0).map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
    fn data_root(&mut self, template: &str) -> io::Result<PathBuf> {
        KnownFolders.resolve(template)
    }
    fn storage_locations(&mut self, template: &str) -> io::Result<Vec<String>> {
        let path = KnownFolders
            .resolve(template)?
            .join("config/storage-location.yaml");
        WindowsFs::reject_reparse(&path)?;
        if !path.try_exists()? {
            return Ok(vec![]);
        }
        if path.metadata()?.len() > 65536 {
            return Err(io::Error::other("oversized storage pointer"));
        }
        parse_storage(&std::fs::read(&path)?)
    }
    fn remove_data(&mut self, template: &str) -> io::Result<()> {
        WindowsFs::default().remove_tree(&KnownFolders.resolve(template)?)
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    tasks: Vec<Task>,
    result: PathBuf,
    gated: bool,
}
fn encode(request: &Request) -> io::Result<String> {
    Ok(serde_json::to_vec(request)
        .map_err(io::Error::other)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn decode(value: &str) -> io::Result<Request> {
    if value.len() > 60_000 || !value.len().is_multiple_of(2) || !value.is_ascii() {
        return Err(io::Error::other("invalid task request"));
    }
    let bytes = value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| {
            u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).map_err(io::Error::other)
        })
        .collect::<io::Result<Vec<_>>>()?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}
/// Called before payload loading or uninstall self-copy. A task flag never proves
/// elevation, and user mode cannot be used to run privileged tasks.
pub fn hidden_task(raw: &str) -> io::Result<Option<i32>> {
    let mut parts = raw.split_whitespace();
    let Some(flag) = parts.next() else {
        return Ok(None);
    };
    let elevated = match flag {
        "--nyanpasu-elevated-task" => true,
        "--nyanpasu-user-task" => false,
        _ => return Ok(None),
    };
    let request = decode(
        parts
            .next()
            .ok_or_else(|| io::Error::other("missing task request"))?,
    )?;
    if parts.next().is_some()
        || (elevated && !commands::is_elevated())
        || request.tasks.iter().any(|t| t.privileged() != elevated)
    {
        return Err(io::Error::other("invalid task execution context"));
    }
    if request.gated {
        if !elevated {
            return Err(io::Error::other("missing elevation"));
        }
        let ready = request.result.with_extension("ready");
        let commit = request.result.with_extension("commit");
        WindowsFs::reject_reparse(&request.result)?;
        std::fs::File::create_new(&ready)?;
        let start = Instant::now();
        while !commit.try_exists()? {
            if !request.result.try_exists()? || start.elapsed() > Duration::from_secs(600) {
                return Ok(Some(1));
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    let result = system_state::execute_batch(&request.tasks, &mut WindowsState);
    // Open the pre-created file; do not create a caller-selected elevated output.
    use std::io::Write;
    WindowsFs::reject_reparse(&request.result)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&request.result)?;
    file.write_all(&serde_json::to_vec(&result).map_err(io::Error::other)?)?;
    file.sync_all()?;
    Ok(Some(result.exit_code))
}
/// A different interactive account cannot traverse the administrator's profile.
/// Use a randomly named ProgramData directory, granting only that SID, SYSTEM and
/// administrators access. The child copy is always launched at user integrity.
fn user_task_directory() -> io::Result<tempfile::TempDir> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            SetFileSecurityW,
        },
    };
    let path = KnownFolders.resolve("{ProgramData}/nyanpasu-task")?;
    let root = path
        .parent()
        .ok_or_else(|| io::Error::other("ProgramData has no parent"))?;
    WindowsFs::reject_reparse(root)?;
    let directory = tempfile::Builder::new()
        .prefix("nyanpasu-task-")
        .tempdir_in(root)?;
    let sid = commands::shell_user_sid()?;
    let sddl = wide(format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"
    ));
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            1,
            &mut descriptor,
            None,
        )
        .map_err(io::Error::other)?;
        let result = SetFileSecurityW(
            PCWSTR(wide(directory.path()).as_ptr()),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        )
        .ok()
        .map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result?;
    }
    Ok(directory)
}

pub fn run_tasks(tasks: &[Task], context: TaskContext) -> io::Result<BatchOutcome> {
    if tasks
        .iter()
        .any(|t| t.privileged() != (context == TaskContext::Elevated))
    {
        return Err(io::Error::other("task context mismatch"));
    }
    let elevated = commands::is_elevated();
    let route = system_state::dispatch(
        context,
        elevated,
        context == TaskContext::User && elevated && commands::has_unelevated_shell()?,
    );
    if route == Dispatch::Local {
        return Ok(BatchOutcome::Completed(system_state::execute_batch(
            tasks,
            &mut WindowsState,
        )));
    }
    let directory = if route == Dispatch::Unelevate {
        user_task_directory()?
    } else {
        tempfile::tempdir()?
    };
    let result_file = directory.path().join("result.json");
    std::fs::File::create(&result_file)?;
    let request = Request {
        tasks: tasks.to_vec(),
        result: result_file.clone(),
        gated: false,
    };
    let flag = if route == Dispatch::Elevate {
        "--nyanpasu-elevated-task"
    } else {
        "--nyanpasu-user-task"
    };
    let raw = format!("{flag} {}", encode(&request)?);
    let mut executable = std::env::current_exe()?;
    if route == Dispatch::Unelevate {
        let copy = directory.path().join("task.exe");
        std::fs::copy(&executable, &copy)?;
        executable = copy;
    }
    let exit_code = if route == Dispatch::Elevate {
        match commands::run_elevated(&executable, &raw) {
            Err(e) if e.raw_os_error() == Some(1223) => return Ok(BatchOutcome::Declined),
            result => Some(result?),
        }
    } else {
        let pid = commands::spawn_unelevated(
            &executable,
            &raw,
            executable
                .parent()
                .ok_or_else(|| io::Error::other("executable has no parent"))?,
        )?;
        if !commands::wait_for_pid(pid, Duration::from_secs(120))? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "user cleanup did not finish",
            ));
        }
        None
    };
    let result: BatchResult =
        serde_json::from_slice(&std::fs::read(&result_file)?).map_err(io::Error::other)?;
    if exit_code.is_some_and(|code| code != result.exit_code)
        || result.outcomes.len() != tasks.len()
        || result.outcomes.iter().zip(tasks).any(|(a, b)| &a.task != b)
    {
        return Err(io::Error::other("incomplete task result"));
    }
    Ok(BatchOutcome::Completed(result))
}

/// The broker has acquired the token before the parent touches installed files.
/// Removing the private directory (including on rollback) cancels the wait.
struct CleanupPermit {
    _directory: tempfile::TempDir,
    result: PathBuf,
    tasks: Vec<Task>,
    child: std::thread::JoinHandle<io::Result<i32>>,
}
pub(super) fn authorize(
    tasks: Vec<Task>,
) -> io::Result<Box<dyn crate::plugins::AuthorizedCleanup>> {
    if commands::is_elevated() {
        return Ok(Box::new(crate::plugins::LocalCleanup(tasks)));
    }
    let dir = tempfile::tempdir()?;
    let result = dir.path().join("result.json");
    std::fs::File::create_new(&result)?;
    let raw = format!(
        "--nyanpasu-elevated-task {}",
        encode(&Request {
            tasks: tasks.clone(),
            result: result.clone(),
            gated: true
        })?
    );
    let exe = std::env::current_exe()?;
    let child = std::thread::spawn(move || commands::run_elevated(&exe, &raw));
    let start = Instant::now();
    while !result.with_extension("ready").try_exists()? {
        if child.is_finished() {
            child
                .join()
                .map_err(|_| io::Error::other("cleanup broker panicked"))??;
            return Err(io::Error::other("cleanup not authorized"));
        }
        if start.elapsed() > Duration::from_secs(120) {
            return Err(io::Error::other("authorization timed out"));
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    Ok(Box::new(CleanupPermit {
        _directory: dir,
        result,
        tasks,
        child,
    }))
}
impl crate::plugins::AuthorizedCleanup for CleanupPermit {
    fn commit(
        self: Box<Self>,
        cx: &mut crate::engine::Context<'_>,
        completed: &mut Vec<Task>,
    ) -> Result<(), crate::engine::PluginError> {
        std::fs::File::create_new(self.result.with_extension("commit"))?;
        let code = self
            .child
            .join()
            .map_err(|_| io::Error::other("cleanup broker failed"))??;
        let batch: BatchResult = serde_json::from_slice(&std::fs::read(&self.result)?)?;
        let valid = batch.outcomes.iter().map(|o| &o.task).eq(self.tasks.iter());
        let mut failed = code != 0 || batch.exit_code != 0 || !valid;
        for outcome in batch.outcomes {
            if valid && outcome.result.is_ok() {
                completed.push(outcome.task.clone());
            }
            match outcome.result {
                Ok(result) if !result.starts_with("preserved:") => {
                    cx.events.emit(crate::Event::SystemTask {
                        task: outcome.task.label(),
                        outcome: result,
                    })
                }
                result => {
                    failed |= result.is_err();
                    cx.events.emit(crate::Event::Warning {
                        phase: crate::engine::Phase::AfterUninstall,
                        plugin: "PrivilegedTeardown",
                        technical: format!(
                            "{}: {}",
                            outcome.task.label(),
                            result.unwrap_or_else(|e| e)
                        ),
                    });
                }
            }
        }
        if failed {
            return Err(io::Error::other("cleanup incomplete; retry uninstall").into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn service_acl_survives_an_incomplete_directory_removal() {
        use std::{fs, os::windows::fs::OpenOptionsExt};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("service");
        fs::create_dir_all(root.join("config")).unwrap();
        let acl = root.join("config/acl.list");
        fs::write(&acl, b"S-1-2").unwrap();
        let other = root.join("config/locked");
        fs::write(&other, b"locked").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(other)
            .unwrap();
        assert!(super::remove_service_data(&root).is_err());
        assert_eq!(fs::read(&acl).unwrap(), b"S-1-2");
        drop(lock);
        super::remove_service_data(&root).unwrap();
        assert!(!root.exists());
        let denied = windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult();
        assert_eq!(
            super::super::os_error(denied.into()).kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn storage_pointer_is_typed_and_versioned() {
        let bytes = b"version: 1\nconfig: 'D:/config'\ndata: 'D:/data'\n";
        assert_eq!(
            super::parse_storage(bytes).unwrap(),
            ["D:/config", "D:/data"]
        );
        assert!(super::parse_storage(b"version: 1").is_err());
        assert!(super::parse_storage(b"version: 2").is_err());
        assert!(super::parse_storage(b"version: 1\ndata: [broken").is_err());
    }

    #[test]
    fn storage_yaml_and_installation_boundaries_guard_real_file_cleanup() {
        use super::*;
        use std::fs;
        let local = KnownFolders.resolve("{LocalAppData}/test").unwrap();
        let fixture = tempfile::Builder::new()
            .prefix("nyanpasu-data-test-")
            .tempdir_in(local.parent().unwrap())
            .unwrap();
        let root = fixture.path();
        let name = root.file_name().unwrap().to_string_lossy();
        let template = format!("{{LocalAppData}}/{name}");
        let task = Task::RemoveUserData {
            installation: root.into(),
            dirs: vec![format!("{template}/data")],
            pointer: None,
            preferences: format!(r"Software\{name}"),
        };
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("data/moved")).unwrap();
        fs::create_dir_all(root.join(".nyanpasu-repair")).unwrap();
        fs::write(root.join(".nyanpasu-repair/record.json"), b"repair").unwrap();
        fs::write(root.join("unrecorded.txt"), b"keep").unwrap();
        let yaml = root.join("config/storage-location.yaml");
        let mut lock = WindowsFs::default();
        lock.lock_install(root).unwrap();
        for text in [
            "version: 1\n".into(),
            format!(
                "version: 1\ndata: '{}'\n",
                root.join("data/moved").display()
            ),
        ] {
            fs::write(&yaml, text).unwrap();
            assert!(
                system_state::execute(&task, &mut WindowsState)
                    .unwrap()
                    .starts_with("preserved:")
            );
            assert!(root.join("data/moved").exists());
        }
        fs::remove_file(yaml).unwrap();
        let mut task = task;
        if let Task::RemoveUserData { dirs, .. } = &mut task {
            dirs.push(template);
        }
        system_state::execute(&task, &mut WindowsState).unwrap();
        assert!(!root.join("data").exists());
        assert!(root.join(".nyanpasu-repair/record.json").exists());
        assert!(root.join("unrecorded.txt").exists());
    }
}
