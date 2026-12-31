//! UAC elevation, de-elevated launches and process waits.

use super::{Handle as OwnedHandle, wide};
use crate::{
    plugins::{Commands, RunAs},
    session::Elevation,
};
use std::{io, os::windows::process::CommandExt, path::Path, process::Command, time::Duration};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{
            DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT,
            TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION,
            TOKEN_QUERY, TokenElevation, TokenPrimary,
        },
        System::Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetCurrentProcess, INFINITE,
            LOGON_WITH_PROFILE, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
            WaitForSingleObject,
        },
        UI::{
            Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
        },
    },
    core::{PCWSTR, PWSTR, w},
};

pub(crate) fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = OwnedHandle(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok()
            && elevation.TokenIsElevated != 0
    }
}

/// ShellExecute with a retained process handle and exact child exit status.
pub fn run_elevated(executable: &Path, raw_arguments: &str) -> io::Result<i32> {
    use windows::Win32::{
        System::Threading::GetExitCodeProcess, UI::Shell::SEE_MASK_NOCLOSEPROCESS,
    };
    let exe = wide(executable);
    let params = wide(raw_arguments);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 1,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info)
            .map_err(|e| io::Error::from_raw_os_error((e.code().0 as u32 & 0xffff) as i32))?;
        let process = OwnedHandle(info.hProcess);
        if process.0.is_invalid() {
            return Err(io::Error::other("elevation returned no process handle"));
        }
        if WaitForSingleObject(process.0, INFINITE) == windows::Win32::Foundation::WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0;
        GetExitCodeProcess(process.0, &mut code).map_err(io::Error::other)?;
        Ok(code as i32)
    }
}

/// Starts `exe` as the interactive desktop user. From an elevated process this borrows the
/// shell's (Explorer's) token so the child runs at medium integrity.
pub fn spawn_unelevated(exe: &Path, raw_arguments: &str, directory: &Path) -> io::Result<u32> {
    if !is_elevated() {
        return Ok(Command::new(exe)
            .raw_arg(raw_arguments)
            .current_dir(directory)
            .spawn()?
            .id());
    }
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return Err(io::Error::other(
                "no shell window to borrow a user token from",
            ));
        }
        let mut shell_pid = 0;
        GetWindowThreadProcessId(shell, Some(&mut shell_pid));
        let process = OwnedHandle(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            shell_pid,
        )?);
        let mut shell_token = HANDLE::default();
        OpenProcessToken(process.0, TOKEN_DUPLICATE, &mut shell_token)?;
        let shell_token = OwnedHandle(shell_token);
        let mut token = HANDLE::default();
        DuplicateTokenEx(
            shell_token.0,
            TOKEN_QUERY
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut token,
        )?;
        let token = OwnedHandle(token);

        let app = wide(exe);
        let mut command_line = wide(format!(
            "{} {}",
            quote(&exe.display().to_string()),
            raw_arguments
        ));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        CreateProcessWithTokenW(
            token.0,
            LOGON_WITH_PROFILE,
            PCWSTR(app.as_ptr()),
            Some(PWSTR(command_line.as_mut_ptr())),
            CREATE_UNICODE_ENVIRONMENT,
            None,
            PCWSTR(wide(directory).as_ptr()),
            &startup,
            &mut info,
        )?;
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
        Ok(info.dwProcessId)
    }
}

/// Bounded wait by PID, treating a disappeared process as already exited.
pub fn wait_for_pid(pid: u32, timeout: Duration) -> io::Result<bool> {
    unsafe {
        let process = match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => OwnedHandle(handle),
            Err(e) if e.code().0 as u32 == 0x80070057 => return Ok(true),
            Err(e) => return Err(io::Error::other(e)),
        };
        match WaitForSingleObject(
            process.0,
            timeout.as_millis().min(u32::MAX as u128 - 1) as u32,
        ) {
            windows::Win32::Foundation::WAIT_OBJECT_0 => Ok(true),
            windows::Win32::Foundation::WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }
}
#[derive(Default)]
pub struct WindowsElevation;
impl Elevation for WindowsElevation {
    fn relaunch(&mut self, raw_arguments: &str) -> io::Result<i32> {
        run_elevated(&std::env::current_exe()?, raw_arguments)
    }
}
#[derive(Default)]
pub struct WindowsCommands;
impl Commands for WindowsCommands {
    fn run(&mut self, executable: &Path, arguments: &[&str], run_as: RunAs) -> io::Result<i32> {
        if run_as == RunAs::Elevated && !is_elevated() {
            return run_elevated(
                executable,
                &join_args(&arguments.iter().map(|s| (*s).into()).collect::<Vec<_>>()),
            );
        }
        let mut child = Command::new(executable)
            .args(arguments)
            .creation_flags(0x08000000)
            .spawn()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.code().unwrap_or(1));
            }
            if std::time::Instant::now() >= deadline {
                // Only the helper we started is killed. Teardown can then use SCM
                // even when a broken service binary or loader dialog never exits.
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("helper {} timed out", executable.display()),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn legacy_uninstall(&mut self, executable: &Path, directory: &Path) -> io::Result<i32> {
        Ok(Command::new(executable)
            .raw_arg(format!("/UPDATE _?={}", directory.display()))
            .status()?
            .code()
            .unwrap_or(1))
    }
    fn launch_unelevated(
        &mut self,
        executable: &Path,
        raw_arguments: &str,
        directory: &Path,
    ) -> io::Result<()> {
        spawn_unelevated(executable, raw_arguments, directory).map(|_| ())
    }
    fn authorize_cleanup(
        &mut self,
        tasks: Vec<crate::system_state::Task>,
    ) -> io::Result<Box<dyn crate::plugins::AuthorizedCleanup>> {
        super::system_state::authorize(tasks)
    }
    fn may_stop_service(&mut self, task: &crate::system_state::Task) -> io::Result<bool> {
        use crate::system_state::{Ownership, State, Task};
        let mut state = super::system_state::WindowsState;
        Ok(
            matches!(task,Task::RemoveService{name,..} if state.service_exists(name)?)
                && state.service_ownership(task)? == Ownership::Exclusive,
        )
    }
    fn task_pending(&mut self, task: &crate::system_state::Task) -> io::Result<bool> {
        match crate::system_state::pending(task, &mut super::system_state::WindowsState) {
            // Service ACLs may be admin-readable only. The privileged broker must
            // validate the SID, owner and ImagePath itself before removing anything.
            Err(e)
                if matches!(task, crate::system_state::Task::RemoveService { .. })
                    && !is_elevated()
                    && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                Ok(true)
            }
            status => status,
        }
    }
    fn tasks(
        &mut self,
        tasks: &[crate::system_state::Task],
        context: crate::system_state::TaskContext,
    ) -> io::Result<crate::system_state::BatchOutcome> {
        super::system_state::run_tasks(tasks, context)
    }
}

/// UAC-off desktops have an elevated Explorer token; those user tasks run locally.
pub(crate) fn has_unelevated_shell() -> io::Result<bool> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return Err(io::Error::other("no interactive shell token"));
        }
        let mut pid = 0;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        let process = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        let mut token = HANDLE::default();
        OpenProcessToken(process.0, TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )?;
        Ok(elevation.TokenIsElevated == 0)
    }
}

/// SID of the interactive shell, which can differ from an over-the-shoulder
/// administrator's account. Only used to grant access to a private task copy.
pub(crate) fn shell_user_sid() -> io::Result<String> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return Err(io::Error::other("no interactive shell token"));
        }
        let mut pid = 0;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        let process = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        token_sid(process.0)
    }
}
pub(crate) fn current_sid() -> io::Result<String> {
    token_sid(unsafe { windows::Win32::System::Threading::GetCurrentProcess() })
}
fn token_sid(process: HANDLE) -> io::Result<String> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::{Authorization::ConvertSidToStringSidW, TOKEN_USER, TokenUser},
    };
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle(token);
        let mut len = 0;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            len,
            &mut len,
        )?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let result = sid.to_string().map_err(io::Error::other);
        let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
        result
    }
}
