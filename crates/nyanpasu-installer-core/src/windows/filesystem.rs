use super::{pc, wide};
use crate::{
    session::{Environment, Log, LogLine},
    transaction::{Fs, TXN_PREFIX},
    wizard::Access,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
#[derive(Default)]
pub struct WindowsFs {
    lease: Option<(PathBuf, File)>,
}
impl Drop for WindowsFs {
    fn drop(&mut self) {
        self.unlock_install();
    }
}
fn missing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
struct DurableFile(File);
impl Write for DurableFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()?;
        self.0.sync_all()
    }
}
impl WindowsFs {
    /// Used only for the temporary running uninstaller, never for rollback backups.
    pub fn delete_on_reboot(path: &Path) -> io::Result<()> {
        unsafe { MoveFileExW(pc(&wide(path)), None, MOVEFILE_DELAY_UNTIL_REBOOT) }
            .map_err(io::Error::other)
    }
    pub(crate) fn replace(from: &Path, to: &Path) -> io::Result<()> {
        unsafe {
            MoveFileExW(
                pc(&wide(from)),
                pc(&wide(to)),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(io::Error::other)
    }
    pub(crate) fn reject_reparse(path: &Path) -> io::Result<()> {
        for part in path.ancestors() {
            if let Some(meta) = missing(fs::symlink_metadata(part))?
                && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
            {
                return Err(io::Error::other(format!(
                    "reparse traversal: {}",
                    part.display()
                )));
            }
        }
        Ok(())
    }
}
impl Fs for WindowsFs {
    fn defer_uninstall_backup(&mut self, work: &Path, name: &str) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        if name.contains(['/', '\\']) || crate::transaction::validate_relative(name).is_err() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let cli = work.join("backup").join(name);
        Self::reject_reparse(&cli)?;
        if !cli.try_exists()? || !work.join("committed").try_exists()? {
            return Ok(());
        }
        // Only the locked CLI, journal and empty parents. Never recursively delete.
        let ps = PathBuf::from(
            std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("missing SystemRoot"))?,
        )
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let script = r#"
$work=$env:NYANPASU_COMMITTED_WORK
$backup=Join-Path $work 'backup'
$cli=Join-Path $backup $env:NYANPASU_BACKUP_NAME
$marker=Join-Path $work 'committed'
while ([IO.File]::Exists($marker) -and [IO.File]::Exists($cli)) {
    try { [IO.File]::Delete($cli); break } catch { Start-Sleep -Seconds 2 }
}
if ([IO.File]::Exists($marker) -and ![IO.File]::Exists($cli)) {
    try {
        [IO.Directory]::Delete($backup)
        [IO.File]::Delete((Join-Path $work 'journal.json'))
        [IO.File]::Delete($marker)
        [IO.Directory]::Delete($work)
        [IO.Directory]::Delete((Split-Path -Parent $work))
    } catch {}
}
"#;
        std::process::Command::new(ps)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                script,
            ])
            .env("NYANPASU_COMMITTED_WORK", work)
            .env("NYANPASU_BACKUP_NAME", name)
            .creation_flags(0x08000000)
            .spawn()?;
        Ok(())
    }
    fn lock_install(&mut self, root: &Path) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        Self::reject_reparse(root)?;
        if !root.try_exists()? {
            return Ok(());
        }
        let root = self.normalize(root)?;
        if self.lease.as_ref().is_some_and(|(held, _)| held == &root) {
            return Ok(());
        }
        let path = root.join(crate::transaction::LOCK_NAME);
        Self::reject_reparse(&path)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(0x04000000)
            .open(path)?; // FILE_FLAG_DELETE_ON_CLOSE
        self.lease = Some((root, file));
        Ok(())
    }

    fn unlock_install(&mut self) {
        // The lock deletes itself on close; the folder goes too if that left it empty.
        if let Some((root, file)) = self.lease.take() {
            drop(file);
            let _ = fs::remove_dir(root);
        }
    }

    fn children(&mut self, path: &Path) -> io::Result<Vec<PathBuf>> {
        Self::reject_reparse(path)?;
        match missing(fs::read_dir(path))? {
            Some(entries) => entries.map(|e| e.map(|e| e.path())).collect(),
            None => Ok(vec![]),
        }
    }
    fn work_dir(&mut self, root: &Path) -> io::Result<PathBuf> {
        self.lock_install(root)?;
        Self::reject_reparse(root)?;
        Ok(tempfile::Builder::new()
            .prefix(TXN_PREFIX)
            .tempdir_in(root)?
            .keep())
    }
    fn normalize(&mut self, path: &Path) -> io::Result<PathBuf> {
        let absolute = std::path::absolute(path)?;
        let mut suffix = vec![];
        let mut current = absolute.as_path();
        while !current.try_exists()? {
            suffix.push(
                current
                    .file_name()
                    .ok_or_else(|| io::Error::other("missing path root"))?
                    .to_owned(),
            );
            current = current
                .parent()
                .ok_or_else(|| io::Error::other("missing path parent"))?;
        }
        let mut canonical = dunce::canonicalize(current)?;
        for part in suffix.into_iter().rev() {
            canonical.push(part);
        }
        Ok(canonical)
    }
    fn exists(&mut self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }
    fn read_file(&mut self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        Self::reject_reparse(path)?;
        missing(fs::read(path))
    }
    fn validate_path(&mut self, root: &Path, relative: &str) -> io::Result<()> {
        nyanpasu_installer_format::manifest::validate_relative_path(relative)
            .map_err(io::Error::other)?;
        Self::reject_reparse(&root.join(relative))
    }
    fn create_dir(&mut self, path: &Path) -> io::Result<()> {
        Self::reject_reparse(path)?;
        fs::create_dir(path)
    }
    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn Write + '_>> {
        Self::reject_reparse(path)?;
        Ok(Box::new(DurableFile(File::create_new(path)?)))
    }
    fn write_file(&mut self, path: &Path, reader: &mut dyn Read) -> io::Result<()> {
        Self::reject_reparse(path)?;
        // Atomic journal/marker publication prevents a killed write from looking committed.
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| io::Error::other("missing parent"))?,
        )?;
        io::copy(reader, &mut file)?;
        file.as_file().sync_all()?;
        Self::replace(file.path(), path)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        Self::reject_reparse(from)?;
        Self::reject_reparse(to)?;
        if to.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        // The transaction owns the directory; reject unexpected destinations before replacement.
        Self::replace(from, to)
    }
    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        Self::reject_reparse(path)?;
        missing(fs::remove_file(path)).map(|_| ())
    }
    fn remove_empty_dir(&mut self, path: &Path) -> io::Result<()> {
        Self::reject_reparse(path)?;
        match fs::remove_dir(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(145) => {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
    fn remove_tree(&mut self, path: &Path) -> io::Result<()> {
        Self::reject_reparse(path)?;
        // Never follow a reparse child while deleting a configured data/work directory.
        // Continue past locked backups so only the running helpers remain.
        let mut failure = None;
        for child in self.children(path)? {
            Self::reject_reparse(&child)?;
            let result = if child.is_dir() {
                self.remove_tree(&child)
            } else {
                self.remove_file(&child)
            };
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        missing(fs::remove_dir(path)).map(|_| ())
    }
}
#[derive(Default)]
pub struct WindowsEnvironment;
impl Environment for WindowsEnvironment {
    fn access(&mut self, directory: &Path) -> io::Result<Access> {
        WindowsFs::reject_reparse(directory)?;
        let mut parent = directory;
        while !parent.try_exists()? {
            parent = parent
                .parent()
                .ok_or_else(|| io::Error::other("missing volume"))?;
        }
        let writable = match tempfile::NamedTempFile::new_in(parent) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => false,
            Err(e) => return Err(e),
        };
        Ok(Access {
            directory_writable: writable,
            elevated: super::is_elevated(),
        })
    }
    fn normalize(&mut self, directory: &Path) -> io::Result<PathBuf> {
        WindowsFs::default().normalize(directory)
    }
}
#[derive(Default)]
pub struct FileLog {
    file: Option<File>,
}
impl Log for FileLog {
    fn open(&mut self, product: &str) -> io::Result<PathBuf> {
        let name: String = product
            .chars()
            .map(|c| {
                if c.is_control() || "\\/:*?\"<>|".contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let path = std::env::temp_dir().join(format!("{name}-installer.log"));
        self.file = Some(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?,
        );
        Ok(path)
    }
    fn append(&mut self, line: &LogLine) -> io::Result<()> {
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("log not opened"))?;
        writeln!(f, "{line:?}")?;
        f.flush()
    }
}
