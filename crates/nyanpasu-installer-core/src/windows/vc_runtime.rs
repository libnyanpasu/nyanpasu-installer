//! VC++ acquisition and Authenticode verification; execution is only a batch task.
use super::{pc, wide};
use crate::{
    download::Download,
    events::{DependencyKind, Events},
    payload::Auxiliary,
    vc_runtime::Runtime,
};
use nyanpasu_installer_format::{
    EntryKind,
    vc_runtime::{Architecture, VcRedistMode},
};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND},
    Security::{
        Cryptography::{CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME},
        WinTrust::*,
    },
};

pub struct WindowsVcRuntime {
    auxiliary: Box<dyn Auxiliary>,
    download: Box<dyn Download>,
    directory: Option<tempfile::TempDir>,
}
impl WindowsVcRuntime {
    pub fn new(auxiliary: Box<dyn Auxiliary>) -> Self {
        Self::with_download(auxiliary, Box::new(super::download::WindowsDownload))
    }
    /// Override acquisition without making network calls in adapter tests.
    pub fn with_download(auxiliary: Box<dyn Auxiliary>, download: Box<dyn Download>) -> Self {
        Self {
            auxiliary,
            download,
            directory: None,
        }
    }
}
impl Runtime for WindowsVcRuntime {
    fn obtain(
        &mut self,
        mode: VcRedistMode,
        architecture: Architecture,
        events: &mut dyn Events,
    ) -> io::Result<PathBuf> {
        let dir = tempfile::Builder::new()
            .prefix("nyanpasu-vcredist-")
            .tempdir()?;
        let path = dir
            .path()
            .join(format!("vc_redist.{}.exe", architecture.label()));
        match mode {
            VcRedistMode::Embed => fs::write(
                &path,
                self.auxiliary
                    .read(EntryKind::VcRedist)?
                    .ok_or_else(|| io::Error::other("missing embedded VC++ redistributable"))?,
            )?,
            VcRedistMode::Download => self.download.download(
                architecture.download_url(),
                &path,
                DependencyKind::VcRuntime,
                events,
            )?,
        }
        self.directory = Some(dir);
        Ok(path)
    }
    fn verify(&mut self, path: &Path) -> io::Result<()> {
        verify_microsoft(path).map(drop)
    }
}

struct TrustState(WINTRUST_DATA);
impl Drop for TrustState {
    fn drop(&mut self) {
        self.0.dwStateAction = WTD_STATEACTION_CLOSE;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        unsafe {
            WinVerifyTrust(
                HWND(std::ptr::null_mut()),
                &mut action,
                std::ptr::from_mut(&mut self.0).cast(),
            );
        }
    }
}

/// Hold a read-only sharing lock through execution, preventing replacement after verification.
pub fn verify_microsoft(path: &Path) -> io::Result<File> {
    super::WindowsFs::reject_reparse(path)?;
    let file = OpenOptions::new().read(true).share_mode(1).open(path)?;
    let name = wide(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: pc(&name),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut state = TrustState(WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        // Embedded installers must work offline; Windows still validates the signature,
        // certificate chain and timestamp, using cached trust without network retrieval.
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE | WTD_DISABLE_MD2_MD4,
        ..Default::default()
    });
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let status = WinVerifyTrust(
            HWND(std::ptr::null_mut()),
            &mut action,
            std::ptr::from_mut(&mut state.0).cast(),
        );
        if status != 0 {
            return Err(io::Error::other(format!(
                "WinVerifyTrust failed: 0x{:08x}",
                status as u32
            )));
        }
        let provider = WTHelperProvDataFromStateData(state.0.hWVTStateData);
        if provider.is_null() {
            return Err(io::Error::other("missing Authenticode provider"));
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() {
            return Err(io::Error::other("missing Authenticode signer"));
        }
        let cert = WTHelperGetProvCertFromChain(signer, 0);
        if cert.is_null() || (*cert).pCert.is_null() {
            return Err(io::Error::other("missing signer certificate"));
        }
        let oid = Some(szOID_ORGANIZATION_NAME.as_ptr().cast());
        let len = CertGetNameStringW((*cert).pCert, CERT_NAME_ATTR_TYPE, 0, oid, None);
        let mut organization = vec![0; len as usize];
        if len <= 1
            || CertGetNameStringW(
                (*cert).pCert,
                CERT_NAME_ATTR_TYPE,
                0,
                oid,
                Some(&mut organization),
            ) != len
        {
            return Err(io::Error::other("missing signer organization"));
        }
        let organization = String::from_utf16_lossy(&organization[..organization.len() - 1]);
        if organization != "Microsoft Corporation" {
            return Err(io::Error::other(format!(
                "unexpected signer organization: {organization}"
            )));
        }
    }
    Ok(file)
}

pub fn install(path: &Path) -> io::Result<i32> {
    let _verified = verify_microsoft(path)?;
    // VC setup can take minutes; the generic 30-second service-command timeout is inappropriate.
    let status = std::process::Command::new(path)
        .args(["/install", "/quiet", "/norestart"])
        .creation_flags(0x08000000)
        .status()?;
    status
        .code()
        .ok_or_else(|| io::Error::other("VC++ redistributable returned no exit code"))
}
