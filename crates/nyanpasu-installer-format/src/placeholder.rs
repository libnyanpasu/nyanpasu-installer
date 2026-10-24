//! Fixed wire layout independent of Rust struct padding and host endianness.

use std::io::{self, Seek, SeekFrom, Write};

use snafu::{ResultExt, Snafu};

/// Bytes occupied by the stub locator.
pub const PLACEHOLDER_LEN: usize = 48;
/// Version of the locator and payload format.
pub const FORMAT_VERSION: u16 = 4;
const MAGIC: [u8; 8] = *b"\x9dNYPLD\xe7\xa3";

/// An unpatched locator, for embedding in a PE section.
pub const EMPTY_PLACEHOLDER: [u8; PLACEHOLDER_LEN] = {
    let mut bytes = [0; PLACEHOLDER_LEN];
    let mut i = 0;
    while i < MAGIC.len() {
        bytes[i] = MAGIC[i];
        i += 1;
    }
    bytes[24] = FORMAT_VERSION as u8;
    bytes
};

/// Emit this once at the stub composition root and reference the static (for
/// example with `std::hint::black_box(&PAYLOAD_LOCATOR)`) to retain it at link time.
#[macro_export]
macro_rules! embed_placeholder {
    ($visibility:vis $name:ident) => {
        #[used]
        #[unsafe(link_section = ".nyanpld")]
        $visibility static $name: [u8; $crate::placeholder::PLACEHOLDER_LEN] =
            $crate::placeholder::EMPTY_PLACEHOLDER;
    };
}

/// Locator decoded from the stub's 48-byte block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placeholder {
    /// Absolute file offset, independent of trailing Authenticode certificates.
    pub payload_offset: u64,
    /// Compressed payload size in bytes; zero means a bare uninstaller.
    pub payload_len: u64,
    /// Wire format version.
    pub version: u16,
    /// Reserved feature flags; currently zero.
    pub flags: u16,
}

/// Errors locating or validating a stub locator.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("expected one payload locator, found {count}"))]
    Locate { count: usize },
    #[snafu(display("truncated payload locator at {offset}"))]
    ReadBlock { offset: usize },
    #[snafu(display("unsupported locator version {version}"))]
    ReadVersion { version: u16 },
    #[snafu(display("unsupported locator flags {flags} or reserved bytes"))]
    ReadFlags { flags: u16 },
    #[snafu(display("invalid payload range {offset}+{len} for file length {file_len}"))]
    ReadRange {
        offset: u64,
        len: u64,
        file_len: usize,
    },
    #[snafu(display("cannot seek in payload output: {source}"))]
    SeekOutput { source: io::Error },
    #[snafu(display("cannot write payload locator at {offset}: {source}"))]
    WriteOutput { offset: usize, source: io::Error },
}

impl Placeholder {
    /// Locate a unique magic occurrence in a PE's `.nyanpld` section (or the
    /// entire input for non-PE fixtures). Zero or several return `None`.
    /// Use [`Self::locate`] when the distinction is needed for diagnostics.
    pub fn find(bytes: &[u8]) -> Option<usize> {
        Self::locate(bytes).ok()
    }

    /// Locate exactly one occurrence, reporting missing and ambiguous locators.
    pub fn locate(bytes: &[u8]) -> Result<usize, Error> {
        let ranges = locator_ranges(bytes);
        let mut matches = ranges.into_iter().flat_map(|range| {
            let start = range.start;
            bytes[range]
                .windows(MAGIC.len())
                .enumerate()
                .filter_map(move |(i, window)| (window == MAGIC).then_some(start + i))
        });
        let first = matches.next();
        let count = usize::from(first.is_some()) + matches.count();
        if count != 1 {
            return Err(Error::Locate { count });
        }
        Ok(first.expect("one occurrence was counted"))
    }

    /// Read and validate the locator, including the payload's bounds in this file.
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let index = Self::locate(bytes)?;
        let block = bytes
            .get(index..index + PLACEHOLDER_LEN)
            .ok_or(Error::ReadBlock { offset: index })?;
        let value = Self {
            payload_offset: u64::from_le_bytes(block[8..16].try_into().unwrap()),
            payload_len: u64::from_le_bytes(block[16..24].try_into().unwrap()),
            version: u16::from_le_bytes(block[24..26].try_into().unwrap()),
            flags: u16::from_le_bytes(block[26..28].try_into().unwrap()),
        };
        if value.version != FORMAT_VERSION {
            return Err(Error::ReadVersion {
                version: value.version,
            });
        }
        if value.flags != 0 || block[28..].iter().any(|&b| b != 0) {
            return Err(Error::ReadFlags { flags: value.flags });
        }
        let valid = if value.payload_len == 0 {
            value.payload_offset == 0
        } else {
            value.payload_offset >= (index + PLACEHOLDER_LEN) as u64
                && value
                    .payload_offset
                    .checked_add(value.payload_len)
                    .is_some_and(|end| end <= bytes.len() as u64)
        };
        if !valid {
            return Err(Error::ReadRange {
                offset: value.payload_offset,
                len: value.payload_len,
                file_len: bytes.len(),
            });
        }
        Ok(value)
    }

    /// Patch an already appended payload. Other stub bytes remain unchanged.
    pub fn patch(bytes: &mut [u8], offset: u64, len: u64) -> Result<(), Error> {
        Self::read(bytes)?;
        let index = Self::locate(bytes)?;
        if len == 0
            || offset < (index + PLACEHOLDER_LEN) as u64
            || !offset
                .checked_add(len)
                .is_some_and(|end| end <= bytes.len() as u64)
        {
            return Err(Error::ReadRange {
                offset,
                len,
                file_len: bytes.len(),
            });
        }
        bytes[index + 8..index + 16].copy_from_slice(&offset.to_le_bytes());
        bytes[index + 16..index + 24].copy_from_slice(&len.to_le_bytes());
        Ok(())
    }

    /// Patch a seekable output after appending its payload, without loading the
    /// compressed contents into memory. `stub` is the resource-rewritten bare PE.
    pub fn patch_writer(
        stub: &[u8],
        output: &mut (impl Write + Seek),
        offset: u64,
        len: u64,
    ) -> Result<(), Error> {
        Self::read(stub)?;
        let index = Self::locate(stub)?;
        let file_len = output.seek(SeekFrom::End(0)).context(SeekOutputSnafu)?;
        if len == 0
            || offset < stub.len() as u64
            || !offset.checked_add(len).is_some_and(|end| end <= file_len)
        {
            return Err(Error::ReadRange {
                offset,
                len,
                file_len: usize::try_from(file_len).unwrap_or(usize::MAX),
            });
        }
        let mut fields = [0; 16];
        fields[..8].copy_from_slice(&offset.to_le_bytes());
        fields[8..].copy_from_slice(&len.to_le_bytes());
        output
            .seek(SeekFrom::Start((index + 8) as u64))
            .context(SeekOutputSnafu)?;
        output
            .write_all(&fields)
            .context(WriteOutputSnafu { offset: index })
    }

    /// Slice a validated payload out of the complete executable.
    pub fn payload<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
        let range = self
            .payload_offset
            .checked_add(self.payload_len)
            .and_then(|end| {
                Some(usize::try_from(self.payload_offset).ok()?..usize::try_from(end).ok()?)
            });
        range.and_then(|r| bytes.get(r)).ok_or(Error::ReadRange {
            offset: self.payload_offset,
            len: self.payload_len,
            file_len: bytes.len(),
        })
    }
}

// A setup contains a compressed copy of the bare uninstaller, so magic bytes
// can legitimately recur inside zstd literals. The PE section is authoritative;
// treating the overlay as another stub locator would make valid payloads fail.
fn locator_ranges(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(
            bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
        ))
    }
    fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    }
    let pe = (|| {
        if bytes.get(..2)? != b"MZ" {
            return None;
        }
        let pe = usize::try_from(u32_at(bytes, 0x3c)?).ok()?;
        if bytes.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let count = usize::from(u16_at(bytes, pe.checked_add(6)?)?);
        let optional = usize::from(u16_at(bytes, pe.checked_add(20)?)?);
        let sections = pe.checked_add(24)?.checked_add(optional)?;
        let mut ranges = Vec::new();
        for i in 0..count {
            let section = sections.checked_add(i.checked_mul(40)?)?;
            if bytes.get(section..section.checked_add(8)?)? == b".nyanpld" {
                let len = usize::try_from(u32_at(bytes, section.checked_add(16)?)?).ok()?;
                let start = usize::try_from(u32_at(bytes, section.checked_add(20)?)?).ok()?;
                let end = start.checked_add(len)?;
                bytes.get(start..end)?;
                ranges.push(start..end);
            }
        }
        Some(ranges)
    })();
    pe.unwrap_or_else(|| std::iter::once(0..bytes.len()).collect())
}
