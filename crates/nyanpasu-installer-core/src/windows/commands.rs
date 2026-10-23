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
        ShellExecuteExW(&mut info).map_err(io::Error::other)?;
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
        Ok(Command::new(executable)
            .args(arguments)
            .creation_flags(0x08000000)
            .status()?
            .code()
            .unwrap_or(1))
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
    fn remove_service(&mut self, executable: &Path, data_dir: &Path) -> io::Result<i32> {
        super::WindowsFs::reject_reparse(data_dir)?;
        let literal = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
        // The script and both paths are literal arguments. One elevated process owns
        // uninstall AND cleanup, even when the service executable returns failure.
        let script = format!(
            "$ErrorActionPreference='Stop'; $code=0; try {{ if (Test-Path -LiteralPath {exe}) {{ & {exe} uninstall; $code=$LASTEXITCODE }} }} catch {{ $code=1 }}; try {{ if (Test-Path -LiteralPath {data}) {{ Remove-Item -LiteralPath {data} -Recurse -Force }} }} catch {{ $code=1 }}; exit $code",
            exe = literal(executable),
            data = literal(data_dir)
        );
        let mut system = vec![0u16; 32768];
        let len = unsafe {
            windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut system))
        } as usize;
        if len == 0 || len >= system.len() {
            return Err(io::Error::last_os_error());
        }
        let powershell = std::path::PathBuf::from(String::from_utf16_lossy(&system[..len]))
            .join("WindowsPowerShell/v1.0/powershell.exe");
        self.run(
            &powershell,
            &[
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ],
            RunAs::Elevated,
        )
    }
}
