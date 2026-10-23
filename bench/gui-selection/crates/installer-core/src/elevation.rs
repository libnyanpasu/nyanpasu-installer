//! UAC elevation, de-elevated launches and process waits.

use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, path::Path, process::Command};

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
            WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL},
        },
    },
    core::{PCWSTR, PWSTR, w},
};

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn quote(arg: &str) -> String {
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

/// Starts the current executable elevated through the UAC consent prompt. Returns after the
/// elevated process has been created; the caller is expected to exit.
pub fn relaunch_elevated(args: &[String]) -> io::Result<()> {
    let exe = wide(std::env::current_exe()?);
    let params = wide(join_args(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(io::Error::other)
}

/// Starts `exe` as the interactive desktop user. From an elevated process this borrows the
/// shell's (Explorer's) token so the child runs at medium integrity.
pub fn spawn_unelevated(exe: &Path, args: &[String]) -> io::Result<u32> {
    if !is_elevated() {
        return Ok(Command::new(exe).args(args).spawn()?.id());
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
            join_args(args)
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
            PCWSTR::null(),
            &startup,
            &mut info,
        )?;
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
        Ok(info.dwProcessId)
    }
}

/// Blocks until the process exits. A process that no longer exists counts as exited.
pub fn wait_for_process_exit(pid: u32) -> io::Result<()> {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return Ok(());
        };
        let process = OwnedHandle(process);
        WaitForSingleObject(process.0, INFINITE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn quotes_windows_arguments() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(r"C:\Program Files\x"), r#""C:\Program Files\x""#);
        assert_eq!(quote(r"C:\dir\ "), r#""C:\dir\ ""#);
        assert_eq!(quote(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote(""), r#""""#);
    }
}
