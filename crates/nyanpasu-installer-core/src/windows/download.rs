//! One WinINet transport for both prerequisites. Executed only in isolated guests.
use super::{pc, wide};
use crate::{
    download::{Download, transfer},
    events::{DependencyKind, Events},
};
use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read},
    path::Path,
};
use windows::{
    Win32::Networking::WinInet::*,
    core::{PCWSTR, w},
};

struct Internet(*mut c_void);
impl Internet {
    fn checked(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
    fn number(&self, query: u32) -> io::Result<u64> {
        let mut number = 0u64;
        let mut len = size_of::<u64>() as u32;
        unsafe {
            HttpQueryInfoW(
                self.0,
                query | HTTP_QUERY_FLAG_NUMBER64,
                Some(std::ptr::from_mut(&mut number).cast()),
                &mut len,
                None,
            )
        }
        .map_err(io::Error::other)?;
        Ok(number)
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        let _ = unsafe { InternetCloseHandle(self.0) };
    }
}
impl Read for Internet {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let mut read = 0;
        unsafe {
            InternetReadFile(
                self.0,
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
                &mut read,
            )
        }
        .map_err(io::Error::other)?;
        Ok(read as usize)
    }
}
pub struct WindowsDownload;
impl Download for WindowsDownload {
    fn download(
        &mut self,
        url: &str,
        path: &Path,
        kind: DependencyKind,
        events: &mut dyn Events,
    ) -> io::Result<()> {
        let session = Internet::checked(unsafe {
            InternetOpenW(
                w!("Nyanpasu Installer"),
                INTERNET_OPEN_TYPE_PRECONFIG.0,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        })?;
        let mut request = Internet::checked(unsafe {
            InternetOpenUrlW(
                session.0,
                pc(&wide(url)),
                None,
                INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE,
                None,
            )
        })?;
        let status = request.number(HTTP_QUERY_STATUS_CODE)?;
        if !(200..300).contains(&status) {
            return Err(io::Error::other(format!("HTTP status {status}")));
        }
        let total = request.number(HTTP_QUERY_CONTENT_LENGTH).ok();
        transfer(&mut request, &mut File::create(path)?, total, kind, events)
    }
}
