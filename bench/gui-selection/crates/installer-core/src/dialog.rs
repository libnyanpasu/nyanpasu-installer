//! Native folder picker shared by the PoCs whose toolkit has none.

use std::path::PathBuf;

use windows::Win32::{
    Foundation::HWND,
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    },
    UI::{
        Input::KeyboardAndMouse::GetActiveWindow,
        Shell::{
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
            SIGDN_FILESYSPATH,
        },
    },
};

/// Shows a modal folder picker owned by `owner` (a raw `HWND`). Returns `None` when cancelled.
pub fn pick_folder(owner: isize) -> Option<PathBuf> {
    unsafe {
        // The UI thread is already an STA in every toolkit; S_FALSE or RPC_E_CHANGED_MODE is fine.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.Show(Some(HWND(owner as _))).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as _));
        path
    }
}

/// Raw `HWND` of the calling thread's active window, for toolkits that do not expose their window
/// handle.
pub fn active_window() -> isize {
    unsafe { GetActiveWindow().0 as isize }
}
