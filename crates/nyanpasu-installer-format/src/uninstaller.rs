//! The uninstaller is the setup's own head, as NSIS writes its uninstaller from
//! the installer: the branded stub exactly as it was signed, ahead of the payload,
//! so the payload need not carry a second copy.
//!
//! Signing the setup rewrites three things in that head: the PE checksum and the
//! certificate table entry, which Authenticode leaves out of the signed hash, and
//! the payload locator, which the bundler patches after appending the payload.
//! [`head`] records what the signed stub had; [`rebuild`] puts it back, giving
//! the signed stub byte for byte.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snafu::Snafu;

use crate::placeholder::{EMPTY_PLACEHOLDER, PLACEHOLDER_LEN, Placeholder};

/// Where the uninstaller is installed.
pub const PATH: &str = "uninstall.exe";

/// The setup's first `len` bytes, and what to restore in them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uninstaller {
    /// The signed stub's length, its certificate table included.
    pub len: u64,
    /// SHA-256 of the signed stub.
    pub sha256: [u8; 32],
    /// The signed stub's PE checksum.
    pub checksum: u32,
    /// The signed stub's certificate table entry: file offset and size, zero
    /// when unsigned.
    pub certificate_table: [u32; 2],
}

/// Failures preparing or rebuilding the uninstaller.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("the stub is not a PE image with a certificate table entry"))]
    ReadHeaders,
    #[snafu(display(
        "the stub's certificate table {offset}+{size} does not end the file of {len} bytes"
    ))]
    ReadCertificates { offset: u32, size: u32, len: usize },
    #[snafu(display("the setup is shorter than its uninstaller of {len} bytes"))]
    ReadSetup { len: u64 },
    #[snafu(display("cannot locate the payload locator: {source}"))]
    Locate { source: crate::placeholder::Error },
    #[snafu(display("the rebuilt uninstaller does not match the one the setup was built with"))]
    VerifyHash,
}

/// Offsets of the PE checksum and of the certificate table entry.
fn fields(bytes: &[u8]) -> Option<(usize, usize)> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if bytes.get(..2)? != b"MZ" {
        return None;
    }
    let pe = usize::try_from(u32_at(0x3c)?).ok()?;
    if bytes.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = pe + 24;
    // PE32 or PE32+: the data directories, and their count, start later in PE32+.
    let (count, directories) = match u16_at(optional)? {
        0x10b => (optional + 92, optional + 96),
        0x20b => (optional + 108, optional + 112),
        _ => return None,
    };
    // IMAGE_DIRECTORY_ENTRY_SECURITY
    if u32_at(count)? <= 4 {
        return None;
    }
    let certificates = directories + 4 * 8;
    bytes.get(certificates..certificates + 8)?;
    Some((optional + 64, certificates))
}

/// The head a setup starts with for the signed stub `signed`, and the record to
/// rebuild it from. The head has no certificate table entry, so signing the
/// setup treats the stub's certificates as plain data instead of a signature.
pub fn head(signed: &[u8]) -> Result<(Vec<u8>, Uninstaller), Error> {
    let (checksum_at, certificates_at) = fields(signed).ok_or(Error::ReadHeaders)?;
    let u32_at = |at: usize| u32::from_le_bytes(signed[at..at + 4].try_into().unwrap());
    let (offset, size) = (u32_at(certificates_at), u32_at(certificates_at + 4));
    if size != 0 && offset as usize + size as usize != signed.len() {
        return Err(Error::ReadCertificates {
            offset,
            size,
            len: signed.len(),
        });
    }
    let record = Uninstaller {
        len: signed.len() as u64,
        sha256: Sha256::digest(signed).into(),
        checksum: u32_at(checksum_at),
        certificate_table: [offset, size],
    };
    let mut head = signed.to_vec();
    head[certificates_at..certificates_at + 8].fill(0);
    Ok((head, record))
}

/// The uninstaller a setup was built with, rebuilt from the setup's bytes and
/// checked against its hash.
pub fn rebuild(setup: &[u8], uninstaller: &Uninstaller) -> Result<Vec<u8>, Error> {
    let mut bytes = usize::try_from(uninstaller.len)
        .ok()
        .and_then(|len| setup.get(..len))
        .ok_or(Error::ReadSetup {
            len: uninstaller.len,
        })?
        .to_vec();
    let index = Placeholder::locate(&bytes).map_err(|source| Error::Locate { source })?;
    bytes[index..index + PLACEHOLDER_LEN].copy_from_slice(&EMPTY_PLACEHOLDER);
    let (checksum_at, certificates_at) = fields(&bytes).ok_or(Error::ReadHeaders)?;
    bytes[checksum_at..checksum_at + 4].copy_from_slice(&uninstaller.checksum.to_le_bytes());
    let [offset, size] = uninstaller.certificate_table;
    bytes[certificates_at..certificates_at + 4].copy_from_slice(&offset.to_le_bytes());
    bytes[certificates_at + 4..certificates_at + 8].copy_from_slice(&size.to_le_bytes());
    if <[u8; 32]>::from(Sha256::digest(&bytes)) != uninstaller.sha256 {
        return Err(Error::VerifyHash);
    }
    Ok(bytes)
}
