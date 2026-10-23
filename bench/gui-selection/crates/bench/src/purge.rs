//! Evicts cached file pages so the next launch reads executables and DLLs from disk.
//! Requires administrator rights (SeProfileSingleProcessPrivilege).

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, LUID},
        Security::{
            AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
            SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::w,
};

// Not projected by the `windows` crate.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetSystemInformation(
        class: i32,
        information: *const core::ffi::c_void,
        length: u32,
    ) -> i32;
}

const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;
const MEMORY_FLUSH_MODIFIED_LIST: u32 = 3;
const MEMORY_PURGE_STANDBY_LIST: u32 = 4;

fn enable_profile_privilege() -> windows::core::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )?;
        let mut luid = LUID::default();
        let result = LookupPrivilegeValueW(None, w!("SeProfileSingleProcessPrivilege"), &mut luid)
            .and_then(|()| {
                let privileges = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None)
            });
        let _ = CloseHandle(token);
        result
    }
}

pub fn purge() -> windows::core::Result<()> {
    enable_profile_privilege()?;
    for command in [MEMORY_FLUSH_MODIFIED_LIST, MEMORY_PURGE_STANDBY_LIST] {
        let status = unsafe {
            NtSetSystemInformation(
                SYSTEM_MEMORY_LIST_INFORMATION,
                std::ptr::from_ref(&command).cast(),
                size_of::<u32>() as u32,
            )
        };
        if status < 0 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                status,
            )));
        }
    }
    Ok(())
}
