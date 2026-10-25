//! An immutable, bounded reader over the raw executable mapping (not PE RVAs).
use memmap2::Mmap;
use nyanpasu_installer_format::{PayloadReader, Placeholder};
use snafu::{ResultExt, Snafu};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Snafu)]
pub(crate) enum Error {
    #[snafu(display("Cannot open executable {}", path.display()))]
    Open { path: PathBuf, source: io::Error },
    #[snafu(display("Cannot map executable {}", path.display()))]
    Map { path: PathBuf, source: io::Error },
    #[snafu(display("Invalid executable payload locator"))]
    Locator {
        source: nyanpasu_installer_format::placeholder::Error,
    },
}
pub(crate) struct Image {
    // Deny write/delete sharing for the entire mapping lifetime.
    _file: File,
    map: Mmap,
    locator: Placeholder,
}
impl Image {
    pub fn open(path: &Path) -> Result<Arc<Self>, Error> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .context(OpenSnafu { path })?;
        // The retained file handle prevents modification/truncation of this mapping.
        let map = unsafe { Mmap::map(&file) }.context(MapSnafu { path })?;
        let locator = Placeholder::read(&map).context(LocatorSnafu)?;
        Ok(Arc::new(Self {
            _file: file,
            map,
            locator,
        }))
    }
    pub fn has_payload(&self) -> bool {
        self.locator.payload_len != 0
    }
    /// The whole executable as mapped.
    pub fn bytes(&self) -> &[u8] {
        &self.map
    }
    pub fn reader(
        self: &Arc<Self>,
    ) -> Result<PayloadReader<Reader>, nyanpasu_installer_format::payload::Error> {
        PayloadReader::new(Reader {
            image: self.clone(),
            position: 0,
        })
    }
}
pub(crate) struct Reader {
    image: Arc<Image>,
    position: usize,
}
impl Read for Reader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let start = self.image.locator.payload_offset as usize;
        let len = self.image.locator.payload_len as usize;
        let count = output.len().min(len - self.position);
        output[..count]
            .copy_from_slice(&self.image.map[start + self.position..start + self.position + count]);
        self.position += count;
        Ok(count)
    }
}
