//! Payload and install manifest formats shared by the installer and the bundler.

pub mod manifest;
pub mod payload;
pub mod placeholder;
pub mod record;
pub mod uninstaller;
pub mod vc_runtime;

pub use manifest::{
    Entry, EntryKind, InstallManifest, InstallMode, InstallerOptions, WebView2Mode,
};
pub use payload::{PayloadReader, Progress, write_payload};
pub use placeholder::Placeholder;
pub use record::{InstallRecord, KnownNsisFileSet};

/// Check the runtime entry point without mapping or executing the image.
pub fn fixed_runtime(directory: &std::path::Path, arch: &str) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let path = directory.join("msedgewebview2.exe");
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut f = std::fs::File::open(path)?;
    let mut dos = [0; 64];
    if f.read_exact(&mut dos).is_err() || &dos[..2] != b"MZ" {
        return Ok(false);
    }
    let offset = u32::from_le_bytes(dos[60..].try_into().unwrap());
    f.seek(SeekFrom::Start(offset.into()))?;
    let mut header = [0; 26];
    if f.read_exact(&mut header).is_err() || &header[..4] != b"PE\0\0" {
        return Ok(false);
    }
    let machine = u16::from_le_bytes([header[4], header[5]]);
    let flags = u16::from_le_bytes([header[22], header[23]]);
    Ok(
        matches!((arch, machine), ("x86_64", 0x8664) | ("aarch64", 0xaa64))
            && flags & 0x2002 == 2
            && header[24..] == [11, 2],
    )
}
