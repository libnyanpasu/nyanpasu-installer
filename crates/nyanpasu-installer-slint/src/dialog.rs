//! Native folder selection on the command thread's STA, owned by the Slint HWND.
use snafu::Snafu;
use std::path::PathBuf;
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
            SIGDN_FILESYSPATH,
        },
    },
    core::HRESULT,
};

#[derive(Debug, Snafu)]
pub(crate) enum Error {
    #[snafu(display("Cannot initialize folder picker"))]
    Initialize { source: windows::core::Error },
    #[snafu(display("Cannot select an installation folder"))]
    Select { source: windows::core::Error },
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}
pub(crate) fn pick_folder(owner: isize) -> Result<Option<PathBuf>, Error> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|source| Error::Initialize { source })?;
        let _apartment = Apartment;
        let select = || -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            if let Err(error) = dialog.Show(Some(HWND(owner as _))) {
                if error.code() == HRESULT::from_win32(1223) {
                    return Ok(None);
                }
                return Err(error);
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0.cast()));
            Ok(Some(PathBuf::from(path?)))
        };
        select().map_err(|source| Error::Select { source })
    }
}
