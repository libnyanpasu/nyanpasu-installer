//! Streaming bridge to the shared format. A separate reader supplies auxiliaries
//! before extraction, so WebView2 does not consume the transaction's stream.
use crate::transaction::Payload;
use nyanpasu_installer_format::{EntryKind, PayloadReader};
use std::io::{self, Read, Write};

type WriteUninstaller = Box<dyn FnOnce(&mut dyn Write) -> io::Result<()> + Send>;

pub struct StreamPayload<R: Read> {
    reader: Option<PayloadReader<R>>,
    installed: usize,
    /// Installed files the stream holds; the uninstaller, when any, follows them.
    streamed: usize,
    uninstaller: Option<WriteUninstaller>,
}
impl<R: Read> StreamPayload<R> {
    pub fn new(reader: PayloadReader<R>) -> Self {
        let streamed = reader
            .manifest()
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::InstalledFile)
            .count();
        Self {
            reader: Some(reader),
            installed: 0,
            streamed,
            uninstaller: None,
        }
    }
    /// Writes the manifest's uninstaller, which is not in the stream, with `write`.
    pub fn with_uninstaller(
        mut self,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()> + Send + 'static,
    ) -> Self {
        self.uninstaller = Some(Box::new(write));
        self
    }
}
impl<R: Read + Send> Payload for StreamPayload<R> {
    fn repair_stub(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = vec![];
        let write = self
            .uninstaller
            .take()
            .ok_or_else(|| io::Error::other("no repair stub in setup"))?;
        write(&mut bytes)?;
        Ok(Some(bytes))
    }
    fn extract(&mut self, index: usize, mut output: &mut dyn Write) -> io::Result<()> {
        if index != self.installed {
            return Err(io::Error::other("out-of-order payload access"));
        }
        if index == self.streamed
            && let Some(write) = self.uninstaller.take()
        {
            self.installed += 1;
            return write(output);
        }
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| io::Error::other("payload already finished"))?;
        while let Some(entry) = reader.next_entry() {
            if entry.kind == EntryKind::InstalledFile {
                reader
                    .extract_next(&mut output, |_| {})
                    .map_err(io::Error::other)?;
                self.installed += 1;
                return Ok(());
            }
            reader
                .extract_next(&mut io::sink(), |_| {})
                .map_err(io::Error::other)?;
        }
        Err(io::Error::other("missing installed entry"))
    }
    fn finish(&mut self) -> io::Result<()> {
        let mut reader = self
            .reader
            .take()
            .ok_or_else(|| io::Error::other("payload already finished"))?;
        while let Some(entry) = reader.next_entry() {
            if entry.kind == EntryKind::InstalledFile {
                return Err(io::Error::other("unread installed entry"));
            }
            reader
                .extract_next(&mut io::sink(), |_| {})
                .map_err(io::Error::other)?;
        }
        reader.finish().map_err(io::Error::other)
    }
}
/// Payload-less uninstall implementation; extraction is always an error.
pub struct NoPayload;
impl Payload for NoPayload {
    fn extract(&mut self, _: usize, _: &mut dyn Write) -> io::Result<()> {
        Err(io::Error::other("no payload"))
    }
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}
/// Independently opened payload access, used by the WebView2 adapter and license viewer.
pub trait Auxiliary: Send {
    fn read(&mut self, kind: EntryKind) -> io::Result<Option<Vec<u8>>>;
}
/// The factory may open another bounded reader over the same mapped executable.
pub struct AuxiliaryReader<F>(pub F);
impl<F, R> Auxiliary for AuxiliaryReader<F>
where
    F: FnMut() -> io::Result<PayloadReader<R>> + Send,
    R: Read,
{
    fn read(&mut self, kind: EntryKind) -> io::Result<Option<Vec<u8>>> {
        let mut reader = (self.0)()?;
        let mut found = None;
        while let Some(entry) = reader.next_entry() {
            if entry.kind == kind {
                if found.is_some() {
                    return Err(io::Error::other("duplicate auxiliary entry"));
                }
                let mut bytes = Vec::new();
                reader
                    .extract_next(&mut bytes, |_| {})
                    .map_err(io::Error::other)?;
                found = Some(bytes);
            } else {
                reader
                    .extract_next(&mut io::sink(), |_| {})
                    .map_err(io::Error::other)?;
            }
        }
        reader.finish().map_err(io::Error::other)?;
        Ok(found)
    }
}
