//! Win32 adapters. Construct on the composition root; effects run on the worker.
mod commands;
mod filesystem;
mod processes;
mod registry;
mod shell;
mod webview;
pub use commands::{WindowsCommands, WindowsElevation, is_elevated, wait_for_pid};
pub use filesystem::{FileLog, WindowsEnvironment, WindowsFs};
pub use processes::{WindowsProcesses, parent_image};
pub use registry::WindowsRegistry;
pub use shell::{KnownFolders, WindowsShell};
use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt};
pub use webview::WindowsWebView;
use windows::{
    Win32::Foundation::{CloseHandle, HANDLE, WIN32_ERROR},
    core::PCWSTR,
};
fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}
fn pc(value: &[u16]) -> PCWSTR {
    PCWSTR(value.as_ptr())
}
fn os_error(error: windows::core::Error) -> io::Error {
    let hr = error.code().0 as u32;
    if hr >> 16 == 0x8007 {
        io::Error::from_raw_os_error((hr & 0xffff) as i32)
    } else {
        io::Error::other(error)
    }
}
fn win(code: WIN32_ERROR) -> io::Result<()> {
    if code.0 == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.0 as i32))
    }
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
/// Attach to the invoking console; no new console window is created.
pub fn attach_console() {
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(u32::MAX);
    }
}

mod system_state;
pub use system_state::hidden_task;

mod vc_runtime;
pub use vc_runtime::WindowsVcRuntime;

mod download;

pub(crate) fn short_image(path: &std::path::Path) -> Option<std::path::PathBuf> {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let mut buf = vec![0; 32768];
    let len = unsafe { GetShortPathNameW(pc(&wide(path)), Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let short = String::from_utf16(&buf[..len]).ok()?;
    (!short.eq_ignore_ascii_case(&path.to_string_lossy())).then(|| short.into())
}
