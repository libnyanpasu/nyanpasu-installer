use super::{Handle, WindowsFs, wait_for_pid, wide, win};
use crate::{model::Scope, plugins::Processes};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_FILES},
        System::{
            Diagnostics::ToolHelp::*, RemoteDesktop::ProcessIdToSessionId, RestartManager::*,
            Threading::*,
        },
    },
    core::{PCWSTR, PWSTR},
};
/// How long terminated processes get to finish exiting.
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(10);
#[derive(Default)]
pub struct WindowsProcesses {
    directory: std::path::PathBuf,
    keep: Vec<String>,
}
impl WindowsProcesses {
    fn instance_image(&self, path: &Path) -> bool {
        if self.directory.as_os_str().is_empty()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return false;
        }
        let root = format!("{}\\", crate::integration::normalized(&self.directory));
        if crate::integration::normalized(path).starts_with(&root) {
            return true;
        }
        // Only resolve 8.3 aliases when lexical containment failed.
        (path.as_os_str().to_string_lossy().contains('~')
            || self.directory.as_os_str().to_string_lossy().contains('~'))
            && path
                .ancestors()
                .skip(1)
                .any(|p| crate::integration::same_target(p, &self.directory))
    }
    fn owned_pid(&self, pid: u32) -> io::Result<bool> {
        let handle = Handle(
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map_err(super::os_error)?,
        );
        Ok(self.instance_image(&image(&handle)?))
    }
    fn protected(&self, pid: u32) -> bool {
        if self.keep.is_empty() {
            return false;
        }
        let name = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .ok()
            .and_then(|h| image(&Handle(h)).ok())
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .or_else(|| {
                processes()
                    .ok()?
                    .into_iter()
                    .find(|(id, _)| *id == pid)
                    .map(|(_, name)| name)
            });
        name.is_some_and(|n| self.keep.iter().any(|k| k.eq_ignore_ascii_case(&n)))
    }
}
fn session(pid: u32) -> io::Result<u32> {
    let mut id = 0;
    unsafe { ProcessIdToSessionId(pid, &mut id) }.map_err(io::Error::other)?;
    Ok(id)
}
fn session_allowed(scope: Scope, same_session: bool) -> bool {
    scope == Scope::AllUsers || same_session
}
fn permitted(pid: u32, scope: Scope) -> bool {
    pid != std::process::id()
        && session_allowed(
            scope,
            session(pid)
                .ok()
                .zip(session(std::process::id()).ok())
                .is_some_and(|(a, b)| a == b),
        )
}
fn unavailable_process(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(87 | 1168))
        || error.kind() == io::ErrorKind::PermissionDenied
}
fn processes() -> io::Result<Vec<(u32, String)>> {
    unsafe {
        let snapshot =
            Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(io::Error::other)?);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut result = vec![];
        let mut next = Process32FirstW(snapshot.0, &mut entry);
        loop {
            match next {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
                Err(e) => return Err(io::Error::other(e)),
            }
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            result.push((
                entry.th32ProcessID,
                String::from_utf16_lossy(&entry.szExeFile[..len]),
            ));
            next = Process32NextW(snapshot.0, &mut entry);
        }
        Ok(result)
    }
}
fn image(handle: &Handle) -> io::Result<std::path::PathBuf> {
    let mut name = vec![0u16; 32768];
    let mut len = name.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(name.as_mut_ptr()),
            &mut len,
        )
    }
    .map_err(super::os_error)?;
    Ok(String::from_utf16_lossy(&name[..len as usize]).into())
}
struct Restart(u32);
impl Drop for Restart {
    fn drop(&mut self) {
        unsafe {
            let _ = RmEndSession(self.0);
        }
    }
}
impl Restart {
    fn new(directory: &Path, keep: &[String]) -> io::Result<Self> {
        fn files(dir: &Path, keep: &[String], out: &mut Vec<Vec<u16>>) -> io::Result<()> {
            WindowsFs::reject_reparse(dir)?;
            if !dir.try_exists()? {
                return Ok(());
            }
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                WindowsFs::reject_reparse(&path)?;
                if path.file_name().is_some_and(|n| {
                    n.to_string_lossy()
                        .starts_with(crate::transaction::TXN_PREFIX)
                        || n == crate::transaction::LOCK_NAME
                        || keep
                            .iter()
                            .any(|k| k.eq_ignore_ascii_case(&n.to_string_lossy()))
                }) {
                    continue;
                }
                if path.is_dir() {
                    files(&path, keep, out)?;
                } else {
                    out.push(wide(path));
                }
            }
            Ok(())
        }
        let mut names = vec![];
        files(directory, keep, &mut names)?;
        let mut handle = 0;
        let mut key = [0u16; 33];
        win(unsafe { RmStartSession(&mut handle, None, PWSTR(key.as_mut_ptr())) })?;
        let result = Self(handle);
        for chunk in names.chunks(1024) {
            let pointers: Vec<_> = chunk.iter().map(|v| PCWSTR(v.as_ptr())).collect();
            win(unsafe { RmRegisterResources(result.0, Some(&pointers), None, None) })?;
        }
        Ok(result)
    }
    fn list(&self) -> io::Result<Vec<RM_PROCESS_INFO>> {
        let mut needed = 0;
        let mut count = 0;
        let mut reasons = 0;
        let mut list = vec![];
        loop {
            let code = unsafe {
                RmGetList(
                    self.0,
                    &mut needed,
                    &mut count,
                    if list.is_empty() {
                        None
                    } else {
                        Some(list.as_mut_ptr())
                    },
                    &mut reasons,
                )
            };
            if code == ERROR_MORE_DATA {
                list.resize(needed as usize, RM_PROCESS_INFO::default());
                count = needed;
                continue;
            }
            win(code)?;
            list.truncate(count as usize);
            return Ok(list);
        }
    }
}
impl Processes for WindowsProcesses {
    fn select_instance(&mut self, directory: &Path) {
        self.directory = directory.into();
    }
    fn preserve_running(&mut self, names: &[String]) {
        self.keep = names.to_vec();
    }
    fn graceful_stop(
        &mut self,
        names: &[String],
        scope: Scope,
        timeout: Duration,
    ) -> io::Result<bool> {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::*,
        };
        // Hold process handles throughout the handshake/wait to prevent PID reuse.
        let mut targets = vec![];
        for (pid, name) in processes()? {
            if !permitted(pid, scope) || !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let Ok(handle) = (unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            }) else {
                continue;
            };
            let handle = Handle(handle);
            let path = image(&handle)?;
            if self.instance_image(&path)
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&name))
            {
                targets.push((pid, handle));
            }
        }
        struct Enumeration {
            pids: Vec<u32>,
            windows: Vec<HWND>,
        }
        unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> windows::core::BOOL {
            let enumeration = unsafe { &mut *(param.0 as *mut Enumeration) };
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if enumeration.pids.contains(&pid) {
                enumeration.windows.push(hwnd);
            }
            true.into()
        }
        let mut enumeration = Enumeration {
            pids: targets.iter().map(|(pid, _)| *pid).collect(),
            windows: vec![],
        };
        unsafe {
            EnumWindows(
                Some(visit),
                LPARAM(std::ptr::from_mut(&mut enumeration) as isize),
            )
            .map_err(io::Error::other)?;
            let mut previous = HWND::default();
            while let Ok(hwnd) = FindWindowExW(
                Some(HWND_MESSAGE),
                Some(previous),
                PCWSTR::null(),
                PCWSTR::null(),
            ) {
                if hwnd.is_invalid() {
                    break;
                }
                let _ = visit(hwnd, LPARAM(std::ptr::from_mut(&mut enumeration) as isize));
                previous = hwnd;
            }
        }
        let start = Instant::now();
        for message in [WM_QUERYENDSESSION, WM_ENDSESSION] {
            for hwnd in &enumeration.windows {
                let remaining = timeout.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Ok(false);
                }
                unsafe {
                    // A hung window must not hold the installer indefinitely.
                    SendMessageTimeoutW(
                        *hwnd,
                        message,
                        WPARAM(1),
                        LPARAM(ENDSESSION_CLOSEAPP as isize),
                        SMTO_ABORTIFHUNG | SMTO_BLOCK,
                        remaining.as_millis().min(1000) as u32,
                        None,
                    );
                }
            }
        }
        for (_, handle) in targets {
            let remaining = timeout
                .saturating_sub(start.elapsed())
                .as_millis()
                .min(u32::MAX as u128 - 1) as u32;
            if unsafe { WaitForSingleObject(handle.0, remaining) }
                != windows::Win32::Foundation::WAIT_OBJECT_0
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn wait_for_exit(
        &mut self,
        executable: &Path,
        scope: Scope,
        timeout: Duration,
    ) -> io::Result<bool> {
        use crate::transaction::Fs;
        let start = Instant::now();
        for (pid, _) in processes()? {
            if !permitted(pid, scope) {
                continue;
            }
            let Ok(handle) =
                (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
            else {
                continue;
            };
            let handle = Handle(handle);
            if let Ok(path) = image(&handle)
                && WindowsFs::default().same_directory(&path, executable)?
                && !wait_for_pid(pid, timeout.saturating_sub(start.elapsed()))?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn locking(&mut self, directory: &Path, scope: Scope) -> io::Result<Vec<String>> {
        Ok(Restart::new(directory, &self.keep)?
            .list()?
            .into_iter()
            .filter(|p| {
                permitted(p.Process.dwProcessId, scope)
                    && !self.protected(p.Process.dwProcessId)
                    && self.owned_pid(p.Process.dwProcessId).unwrap_or(true)
            })
            .map(|p| {
                String::from_utf16_lossy(
                    &p.strAppName[..p
                        .strAppName
                        .iter()
                        .position(|c| *c == 0)
                        .unwrap_or(p.strAppName.len())],
                )
            })
            .collect())
    }
    fn running(&mut self, names: &[String], scope: Scope) -> io::Result<Vec<String>> {
        Ok(processes()?
            .into_iter()
            .filter(|(pid, name)| {
                permitted(*pid, scope)
                    && names.iter().any(|n| n.eq_ignore_ascii_case(name))
                    && self.owned_pid(*pid).unwrap_or(true)
            })
            .map(|(_, name)| name)
            .collect())
    }
    fn close_locked(&mut self, directory: &Path, scope: Scope) -> io::Result<()> {
        let restart = Restart::new(directory, &self.keep)?;
        for process in restart.list()? {
            if process.Process.dwProcessId == std::process::id()
                || !permitted(process.Process.dwProcessId, scope)
                || self.protected(process.Process.dwProcessId)
                || !self.owned_pid(process.Process.dwProcessId).unwrap_or(false)
            {
                win(unsafe {
                    RmAddFilter(
                        restart.0,
                        PCWSTR::null(),
                        Some(&process.Process),
                        PCWSTR::null(),
                        RmNoShutdown,
                    )
                })?;
            }
        }
        win(unsafe { RmShutdown(restart.0, 0, None) })
    }
    fn terminate(&mut self, names: &[String], scope: Scope) -> io::Result<()> {
        let mut ended = vec![];
        for (pid, name) in processes()? {
            if !permitted(pid, scope) || !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                continue;
            }
            // Probe and terminate on the same handle. A PID may disappear
            // between the Toolhelp snapshot and OpenProcess. Denied images
            // stay visible in the lock UI but never qualify by name alone.
            let opened = unsafe {
                OpenProcess(
                    PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            }
            .map_err(super::os_error);
            let handle = match opened {
                Ok(h) => Handle(h),
                Err(e) if unavailable_process(&e) => continue,
                Err(e) => return Err(e),
            };
            let path = match image(&handle) {
                Ok(path) => path,
                Err(e) if unavailable_process(&e) => continue,
                Err(e) => return Err(e),
            };
            if self.instance_image(&path)
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&name))
                && permitted(pid, scope)
            {
                if let Err(e) = unsafe { TerminateProcess(handle.0, 1) }.map_err(super::os_error) {
                    if unavailable_process(&e) {
                        continue;
                    }
                    return Err(e);
                }
                ended.push((name, handle));
            }
        }
        // TerminateProcess only starts the termination: until the process has
        // exited it still holds its files, and removing them right after fails
        // with a sharing violation (a core's cache in the app's data folder).
        let start = Instant::now();
        for (name, handle) in ended {
            let remaining = TERMINATE_TIMEOUT
                .saturating_sub(start.elapsed())
                .as_millis() as u32;
            if unsafe { WaitForSingleObject(handle.0, remaining) }
                != windows::Win32::Foundation::WAIT_OBJECT_0
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{name} did not exit after being terminated"),
                ));
            }
        }
        Ok(())
    }
}

/// Updaters run out of a temporary directory, so use the launching image.
pub fn parent_image() -> io::Result<std::path::PathBuf> {
    unsafe {
        let snapshot =
            Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(io::Error::other)?);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(snapshot.0, &mut entry).map_err(io::Error::other)?;
        while entry.th32ProcessID != std::process::id() {
            Process32NextW(snapshot.0, &mut entry).map_err(io::Error::other)?;
        }
        let parent = Handle(
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                entry.th32ParentProcessID,
            )
            .map_err(io::Error::other)?,
        );
        image(&parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subprocess_boundaries_and_session_policy() {
        let mut processes = WindowsProcesses::default();
        processes.select_instance(Path::new(r"C:\App"));
        assert!(processes.instance_image(Path::new(r"\\?\C:\APP\WebView2\msedgewebview2.exe")));
        assert!(!processes.instance_image(Path::new(r"C:\App2\app.exe")));
        assert!(!processes.instance_image(Path::new(r"C:\App\..\Elsewhere\app.exe")));
        assert!(session_allowed(Scope::AllUsers, false));
        assert!(!session_allowed(Scope::CurrentUser, false));
        assert!(session_allowed(Scope::CurrentUser, true));
        assert!(unavailable_process(&io::Error::from_raw_os_error(87)));
        assert!(unavailable_process(&io::Error::from_raw_os_error(5)));
    }
}
