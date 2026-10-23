//! Process control and resource sampling.

use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};

use serde::Serialize;
use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            ProcessStatus::{
                GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
            },
            Threading::{
                CREATE_SUSPENDED, CreateProcessW, GetExitCodeProcess, GetProcessId,
                GetProcessTimes, OpenProcessToken, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW,
                TerminateProcess, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL, WM_CLOSE},
        },
    },
    core::{PCWSTR, PWSTR, w},
};

pub struct Child {
    pub process: HANDLE,
    thread: HANDLE,
    pub pid: u32,
}

impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.thread);
            let _ = CloseHandle(self.process);
        }
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn quote(arg: &str) -> String {
    if arg.is_empty() || arg.contains([' ', '\t']) {
        format!("\"{arg}\"")
    } else {
        arg.to_owned()
    }
}

/// Creates the process suspended so observers can be installed before it runs.
pub fn spawn_suspended(exe: &Path, args: &[String]) -> windows::core::Result<Child> {
    let mut command_line = wide(
        std::iter::once(quote(&exe.display().to_string()))
            .chain(args.iter().map(|a| quote(a)))
            .collect::<Vec<_>>()
            .join(" "),
    );
    let app = wide(exe);
    let cwd = wide(exe.parent().unwrap_or(Path::new(".")));
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            PCWSTR(cwd.as_ptr()),
            &startup,
            &mut info,
        )?;
    }
    Ok(Child {
        process: info.hProcess,
        thread: info.hThread,
        pid: info.dwProcessId,
    })
}

/// Starts `exe` through the `runas` verb (UAC consent when the caller is not elevated).
pub fn spawn_runas(exe: &Path, args: &[String]) -> windows::core::Result<Child> {
    let file = wide(exe);
    let params = wide(args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info)?;
        Ok(Child {
            process: info.hProcess,
            thread: HANDLE::default(),
            pid: GetProcessId(info.hProcess),
        })
    }
}

pub fn is_elevated(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        ok.ok()?;
        Some(elevation.TokenIsElevated != 0)
    }
}

impl Child {
    pub fn resume(&self) {
        unsafe {
            ResumeThread(self.thread);
        }
    }

    pub fn exit_code(&self) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            GetExitCodeProcess(self.process, &mut code).ok()?;
            Some(code)
        }
    }

    /// Sends WM_CLOSE and waits; terminates after `grace_ms`. Returns how the process ended.
    pub fn close(&self, hwnd: Option<HWND>, grace_ms: u32) -> &'static str {
        unsafe {
            if self.exit_code().is_some() {
                return "exited";
            }
            if let Some(hwnd) = hwnd {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                if WaitForSingleObject(self.process, grace_ms) == WAIT_OBJECT_0 {
                    return "closed";
                }
            }
            let _ = TerminateProcess(self.process, 1);
            WaitForSingleObject(self.process, 5000);
            "killed"
        }
    }

    pub fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.process, timeout_ms) == WAIT_OBJECT_0 }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Memory {
    pub working_set_mib: f64,
    pub private_mib: f64,
    pub peak_working_set_mib: f64,
}

const MIB: f64 = 1024.0 * 1024.0;

pub fn memory(process: HANDLE) -> Memory {
    unsafe {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let _ = GetProcessMemoryInfo(
            process,
            std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );
        Memory {
            working_set_mib: counters.WorkingSetSize as f64 / MIB,
            private_mib: counters.PrivateUsage as f64 / MIB,
            peak_working_set_mib: counters.PeakWorkingSetSize as f64 / MIB,
        }
    }
}

/// User + kernel CPU time in milliseconds. Valid after exit while the handle is open.
pub fn cpu_ms(process: HANDLE) -> f64 {
    unsafe {
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if GetProcessTimes(process, &mut c, &mut e, &mut k, &mut u).is_err() {
            return f64::NAN;
        }
        let ticks =
            |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64;
        (ticks(k) + ticks(u)) / 10_000.0
    }
}
