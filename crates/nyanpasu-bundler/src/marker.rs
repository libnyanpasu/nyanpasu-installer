//! Tauri updater identity marker, as defined by tauri-bundler `bundle.rs`.

use snafu::Snafu;

const UNKNOWN: &[u8] = b"__TAURI_BUNDLE_TYPE_VAR_UNK";
const NSIS: &[u8] = b"__TAURI_BUNDLE_TYPE_VAR_NSS";

/// A main binary without the updater marker must not silently be packed.
#[derive(Debug, Snafu)]
#[snafu(display("main binary has neither UNK nor NSS Tauri bundle-type marker"))]
pub struct Error;

/// Replace all marker occurrences without changing binary size.
pub fn patch_bundle_type(bytes: &mut [u8]) -> Result<usize, Error> {
    let mut count = 0;
    let mut offset = 0;
    while offset + UNKNOWN.len() <= bytes.len() {
        if &bytes[offset..offset + UNKNOWN.len()] == UNKNOWN {
            bytes[offset..offset + NSIS.len()].copy_from_slice(NSIS);
            count += 1;
            offset += UNKNOWN.len();
        } else {
            offset += 1;
        }
    }
    if count == 0 && !bytes.windows(NSIS.len()).any(|window| window == NSIS) {
        return Err(Error);
    }
    Ok(count)
}
