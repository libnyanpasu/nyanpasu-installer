//! Streaming zstd payload IO. The decompressed stream is a little-endian u32
//! header length, postcard manifest, then each entry's exact content bytes.

use std::io::{self, BufRead, BufReader, Read, Write};

use sha2::{Digest, Sha256};
use snafu::{ResultExt, Snafu};

use crate::{Entry, InstallManifest, manifest};

/// Bounds allocation for untrusted manifest headers.
pub const MAX_HEADER_LEN: usize = 16 * 1024 * 1024;
const BUFFER_LEN: usize = 64 * 1024;
/// 64 MiB: the window still spans each pair of similar cores (61 MB apart in
/// rc.2), and the decoder allocates one window (docs/benchmark/compression.md).
const WINDOW_LOG: u32 = 26;
/// Fixed rather than the machine's cores, so a payload is the same bytes on
/// every machine; it splits into only a few jobs anyway.
const WORKERS: u32 = 4;

/// Byte progress includes auxiliary files and uses zero-based entry indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Bytes successfully written so far.
    pub bytes_done: u64,
    /// Sum of all uncompressed entry lengths.
    pub bytes_total: u64,
    /// Index in `InstallManifest::entries`.
    pub entry_index: usize,
}

/// Failures include the affected entry or framing step.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("invalid payload manifest: {source}"))]
    ValidateManifest { source: manifest::Error },
    #[snafu(display("cannot encode payload header: {source}"))]
    EncodeHeader { source: postcard::Error },
    #[snafu(display("cannot decode payload header: {source}"))]
    DecodeHeader { source: postcard::Error },
    #[snafu(display("payload header length {len} exceeds limit"))]
    HeaderLength { len: usize },
    #[snafu(display("cannot create compression stream: {source}"))]
    CreateStream { source: io::Error },
    #[snafu(display("cannot write payload header: {source}"))]
    WriteHeader { source: io::Error },
    #[snafu(display("cannot read payload header: {source}"))]
    ReadHeader { source: io::Error },
    #[snafu(display("cannot open payload entry {path}: {source}"))]
    OpenEntry { path: String, source: io::Error },
    #[snafu(display("cannot read payload entry {path}: {source}"))]
    ReadEntry { path: String, source: io::Error },
    #[snafu(display("cannot write payload entry {path}: {source}"))]
    WriteEntry { path: String, source: io::Error },
    #[snafu(display("entry length differs from manifest for {path} (expected {expected})"))]
    VerifyLength { path: String, expected: u64 },
    #[snafu(display("SHA-256 mismatch for {path}"))]
    VerifyHash {
        path: String,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    #[snafu(display("cannot finish compression stream: {source}"))]
    FinishStream { source: io::Error },
    #[snafu(display("cannot validate end of payload: {source}"))]
    ReadEnd { source: io::Error },
    #[snafu(display("payload has content beyond the declared entries"))]
    TrailingContent,
    #[snafu(display("payload reader cannot continue after a failed entry"))]
    ContinueFailedReader,
    #[snafu(display("payload still has {remaining} unread entries"))]
    FinishEntries { remaining: usize },
}

/// Write the complete payload without holding file contents in memory. Sources
/// are opened in manifest order and checked again, detecting changes since hashing.
pub fn write_payload<W, F, R>(
    output: W,
    manifest: &InstallManifest,
    mut open: F,
) -> Result<W, Error>
where
    W: Write,
    F: FnMut(&Entry) -> io::Result<R>,
    R: Read,
{
    manifest.validate().context(ValidateManifestSnafu)?;
    let header = postcard::to_allocvec(manifest).context(EncodeHeaderSnafu)?;
    if header.len() > MAX_HEADER_LEN {
        return Err(Error::HeaderLength { len: header.len() });
    }
    // A checksum also detects damage to framing and the manifest, not just files.
    let mut encoder = zstd::stream::write::Encoder::new(output, 19).context(CreateStreamSnafu)?;
    encoder.window_log(WINDOW_LOG).context(CreateStreamSnafu)?;
    encoder.multithread(WORKERS).context(CreateStreamSnafu)?;
    encoder.include_checksum(true).context(CreateStreamSnafu)?;
    encoder
        .write_all(&(header.len() as u32).to_le_bytes())
        .context(WriteHeaderSnafu)?;
    encoder.write_all(&header).context(WriteHeaderSnafu)?;
    let mut buffer = [0; BUFFER_LEN];
    for entry in &manifest.entries {
        let mut input = open(entry).context(OpenEntrySnafu { path: &entry.path })?;
        let mut hash = Sha256::new();
        let mut left = entry.len;
        while left > 0 {
            let chunk = left.min(buffer.len() as u64) as usize;
            let n = input
                .read(&mut buffer[..chunk])
                .context(ReadEntrySnafu { path: &entry.path })?;
            if n == 0 {
                return Err(Error::VerifyLength {
                    path: entry.path.clone(),
                    expected: entry.len,
                });
            }
            encoder
                .write_all(&buffer[..n])
                .context(WriteEntrySnafu { path: &entry.path })?;
            hash.update(&buffer[..n]);
            left -= n as u64;
        }
        if input
            .read(&mut buffer[..1])
            .context(ReadEntrySnafu { path: &entry.path })?
            != 0
        {
            return Err(Error::VerifyLength {
                path: entry.path.clone(),
                expected: entry.len,
            });
        }
        verify_hash(entry, hash)?;
    }
    encoder.finish().context(FinishStreamSnafu)
}

fn verify_hash(entry: &Entry, hash: Sha256) -> Result<(), Error> {
    let actual: [u8; 32] = hash.finalize().into();
    if actual != entry.sha256 {
        return Err(Error::VerifyHash {
            path: entry.path.clone(),
            expected: entry.sha256,
            actual,
        });
    }
    Ok(())
}

/// Sequential extractor. The consumer provides each destination through its own
/// filesystem port; unverified output must stay in staging until this succeeds.
pub struct PayloadReader<R: Read> {
    decoder: zstd::stream::read::Decoder<'static, BufReader<R>>,
    manifest: InstallManifest,
    index: usize,
    done: u64,
    total: u64,
    failed: bool,
    finished: bool,
}

impl<R: Read> PayloadReader<R> {
    /// Read just the bounded header. Pass a source bounded to `payload_len`, not
    /// the entire executable (which may have a certificate table after it).
    pub fn new(input: R) -> Result<Self, Error> {
        let mut decoder = zstd::stream::read::Decoder::new(input)
            .context(CreateStreamSnafu)?
            .single_frame();
        // Match the writer's long window while bounding hostile zstd allocations.
        decoder
            .window_log_max(WINDOW_LOG)
            .context(CreateStreamSnafu)?;
        let mut len = [0; 4];
        decoder.read_exact(&mut len).context(ReadHeaderSnafu)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_HEADER_LEN {
            return Err(Error::HeaderLength { len });
        }
        let mut header = vec![0; len];
        decoder.read_exact(&mut header).context(ReadHeaderSnafu)?;
        let (manifest, remaining): (InstallManifest, _) =
            postcard::take_from_bytes(&header).context(DecodeHeaderSnafu)?;
        if !remaining.is_empty() {
            return Err(Error::TrailingContent);
        }
        manifest.validate().context(ValidateManifestSnafu)?;
        let total = manifest.total_len().context(ValidateManifestSnafu)?;
        Ok(Self {
            decoder,
            manifest,
            index: 0,
            done: 0,
            total,
            failed: false,
            finished: false,
        })
    }

    /// Metadata is available before any output destination needs to be opened.
    pub fn manifest(&self) -> &InstallManifest {
        &self.manifest
    }

    /// Entry whose contents the next call to [`Self::extract_next`] will read.
    pub fn next_entry(&self) -> Option<&Entry> {
        self.manifest.entries.get(self.index)
    }

    /// Stream and verify one entry. Reports progress at most once per 64 KiB
    /// chunk; core may coalesce it further. An error permanently poisons the reader.
    pub fn extract_next(
        &mut self,
        output: &mut impl Write,
        mut progress: impl FnMut(Progress),
    ) -> Result<Option<Entry>, Error> {
        if self.failed {
            return Err(Error::ContinueFailedReader);
        }
        self.failed = true;
        let Some(entry) = self.manifest.entries.get(self.index).cloned() else {
            self.check_end()?;
            self.failed = false;
            return Ok(None);
        };
        let mut buffer = [0; BUFFER_LEN];
        let mut left = entry.len;
        let mut hash = Sha256::new();
        progress(Progress {
            bytes_done: self.done,
            bytes_total: self.total,
            entry_index: self.index,
        });
        while left > 0 {
            let chunk = left.min(buffer.len() as u64) as usize;
            let n = self
                .decoder
                .read(&mut buffer[..chunk])
                .context(ReadEntrySnafu { path: &entry.path })?;
            if n == 0 {
                return Err(Error::VerifyLength {
                    path: entry.path,
                    expected: entry.len,
                });
            }
            output
                .write_all(&buffer[..n])
                .context(WriteEntrySnafu { path: &entry.path })?;
            hash.update(&buffer[..n]);
            left -= n as u64;
            self.done += n as u64;
            progress(Progress {
                bytes_done: self.done,
                bytes_total: self.total,
                entry_index: self.index,
            });
        }
        verify_hash(&entry, hash)?;
        self.index += 1;
        if self.index == self.manifest.entries.len() {
            self.check_end()?;
        }
        self.failed = false;
        Ok(Some(entry))
    }

    fn check_end(&mut self) -> Result<(), Error> {
        if !self.finished {
            let mut byte = [0];
            if self.decoder.read(&mut byte).context(ReadEndSnafu)? != 0 {
                return Err(Error::TrailingContent);
            }
            if !self
                .decoder
                .get_mut()
                .fill_buf()
                .context(ReadEndSnafu)?
                .is_empty()
            {
                return Err(Error::TrailingContent);
            }
            self.finished = true;
        }
        Ok(())
    }

    /// Verify all entries were consumed and the zstd trailer is intact.
    pub fn finish(mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::ContinueFailedReader);
        }
        let remaining = self.manifest.entries.len() - self.index;
        if remaining != 0 {
            return Err(Error::FinishEntries { remaining });
        }
        self.check_end()
    }
}
