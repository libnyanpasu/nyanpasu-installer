//! Same-volume file replacement with an explicit undo journal.
//!
//! Backups survive through `AfterFiles` and integration writes. Once committed,
//! backup cleanup is best effort: a partly deleted backup cannot support rollback.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use snafu::Snafu;

use crate::{
    events::{Detail, Event, Events, StepKind},
    model::{FileSpec, InstallRecord},
};

/// Installed record name; never included in the payload's installed-file inventory.
pub const RECORD_NAME: &str = "install-manifest.json";
const STAGING: &str = ".nyanpasu-staging";
const BACKUP: &str = ".nyanpasu-backup";
/// Reserved prefix for unique, same-volume work directories.
pub const TXN_PREFIX: &str = ".nyanpasu-txn-";
/// Per-directory live-session exclusion file, removed on handle close.
pub const LOCK_NAME: &str = ".nyanpasu-installer.lock";

/// Filesystem operations used by detection and transactions.
///
/// Mutations must be atomic on error. `write_file` atomically publishes durable
/// content; journal/commit markers rely on this ordering. `rename` must not replace an existing destination. Missing
/// files are success for removal. `remove_empty_dir` preserves nonempty directories.
/// Adapters must reject symlinks/reparse points along paths in `validate_path`.
pub trait Fs: Send {
    /// Hold exclusive installation ownership until this port is dropped or locks another root.
    fn lock_install(&mut self, root: &Path) -> io::Result<()>;
    /// Give up that ownership, as dropping the port would, once an uninstall has
    /// removed its files: data the app keeps in the folder can then go too.
    fn unlock_install(&mut self);
    /// Immediate children, missing directory is an empty list.
    fn children(&mut self, path: &Path) -> io::Result<Vec<PathBuf>>;
    /// Atomically create a unique directory under root; never reuse a stale directory.
    fn work_dir(&mut self, root: &Path) -> io::Result<PathBuf>;
    /// Canonicalize existing prefixes, retaining missing suffixes.
    fn normalize(&mut self, path: &Path) -> io::Result<PathBuf>;
    fn same_directory(&mut self, a: &Path, b: &Path) -> io::Result<bool> {
        Ok(self
            .normalize(a)?
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .eq_ignore_ascii_case(
                self.normalize(b)?
                    .to_string_lossy()
                    .replace('\\', "/")
                    .trim_end_matches('/'),
            ))
    }

    fn exists(&mut self, path: &Path) -> io::Result<bool>;
    fn read_file(&mut self, path: &Path) -> io::Result<Option<Vec<u8>>>;
    fn validate_path(&mut self, root: &Path, relative: &str) -> io::Result<()>;
    fn create_dir(&mut self, path: &Path) -> io::Result<()>;
    /// Create a staging file. Flush must report delayed write errors before rename.
    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn Write + '_>>;
    fn write_file(&mut self, path: &Path, reader: &mut dyn Read) -> io::Result<()>;
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove_file(&mut self, path: &Path) -> io::Result<()>;
    fn remove_empty_dir(&mut self, path: &Path) -> io::Result<()>;
    fn defer_uninstall_backup(&mut self, _work: &Path, _name: &str) -> io::Result<()> {
        Ok(())
    }
    fn remove_tree(&mut self, path: &Path) -> io::Result<()>;
}

/// Streaming payload access in installed-file order. The adapter verifies/skips
/// auxiliary entries and forwards installed entries to the supplied staging writer.
pub trait Payload: Send {
    /// Signed bare head, independent of the install file stream.
    fn repair_stub(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn extract(&mut self, index: usize, output: &mut dyn Write) -> io::Result<()>;
    /// Verify remaining auxiliaries and stream termination/checksum before replacing files.
    fn finish(&mut self) -> io::Result<()>;
}

/// A recovery failure retains the path so remaining backups can be reported/recovered.
#[derive(Debug)]
pub struct RecoveryFailure {
    pub path: PathBuf,
    pub source: io::Error,
}

/// A failed transaction step, with structured path and operation context.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Invalid installed paths: {source}"))]
    Paths {
        source: nyanpasu_installer_format::manifest::Error,
    },
    #[snafu(display("Unsafe or duplicate installed path: {path}"))]
    Validate { path: String },
    #[snafu(display("Payload total length exceeds u64"))]
    TotalLength,
    #[snafu(display("Cannot {step:?} {}", path.display()))]
    File {
        step: FileStep,
        path: PathBuf,
        source: io::Error,
    },
    #[snafu(display("Payload length/hash mismatch: {path}"))]
    Verify { path: String },
    #[snafu(display("Installation cancelled"))]
    Cancelled,
    #[snafu(display("Rollback incomplete after {original}; {} recovery failures", failures.len()))]
    Rollback {
        original: Box<Error>,
        failures: Vec<RecoveryFailure>,
    },
}

/// Transaction operation identifiers suitable for diagnostics and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStep {
    Inspect,
    Validate,
    CreateDirectory,
    Extract,
    FinishPayload,
    EncodeRecord,
    Backup,
    Place,
    WriteRecord,
}

fn file_error(step: FileStep, path: &Path, source: io::Error) -> Error {
    Error::File {
        step,
        path: path.into(),
        source,
    }
}

/// Validate Windows-relative payload/record names on every host platform.
pub fn validate_relative(path: &str) -> Result<(), Error> {
    validate_set([path])
}

pub(crate) fn validate_set<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<(), Error> {
    let paths: Vec<_> = paths.into_iter().collect();
    nyanpasu_installer_format::manifest::validate_paths(paths.iter().copied())
        .map_err(|source| Error::Paths { source })?;
    for path in paths {
        if path.split('/').any(|part| {
            part.to_lowercase().starts_with(TXN_PREFIX)
                || [STAGING, BACKUP, RECORD_NAME, LOCK_NAME]
                    .iter()
                    .any(|r| part.eq_ignore_ascii_case(r))
        }) {
            return Err(Error::Validate { path: path.into() });
        }
    }
    Ok(())
}

/// Journal is written and flushed before the first rename. Backups are the source
/// of truth for completed moves, making replay safe after another interrupted recovery.
#[derive(serde::Serialize, serde::Deserialize)]
struct DiskJournal {
    #[serde(default)]
    transaction_id: String,
    original: Vec<String>,
    incoming: Vec<String>,
}

pub(crate) fn matches_transaction(fs: &mut dyn Fs, work: &Path, id: &str) -> io::Result<bool> {
    let Some(bytes) = fs.read_file(&work.join("journal.json"))? else {
        return Ok(false);
    };
    Ok(serde_json::from_slice::<DiskJournal>(&bytes)
        .map_err(io::Error::other)?
        .transaction_id
        == id)
}

// Never erase the commit decision before deleting backups: recursive deletion can
// make partial progress and then fail on a locked file.
fn purge_completed(fs: &mut dyn Fs, work: &Path) -> io::Result<()> {
    fs.remove_tree(&work.join("staging"))?;
    fs.remove_tree(&work.join("backup"))?;
    fs.remove_file(&work.join("journal.json"))?;
    fs.remove_file(&work.join("committed"))?;
    fs.remove_tree(work)
}

/// Include committed backups from earlier updates whose running helpers never exited.
pub fn defer_committed(fs: &mut dyn Fs, root: &Path, names: &[String]) -> io::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    for work in fs.children(root)? {
        let Some(dir) = work
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| s.starts_with(TXN_PREFIX))
        else {
            continue;
        };
        fs.validate_path(root, dir)?;
        if !fs.exists(&work.join("committed"))? {
            continue;
        }
        for name in names {
            if name.contains(['/', '\\']) || validate_relative(name).is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid preserved executable name",
                ));
            }
            fs.defer_uninstall_backup(&work, name)?;
        }
    }
    Ok(())
}

/// Recover stale transactions before detection/execution. Committed cleanup only warns.
pub fn recover_stale(fs: &mut dyn Fs, root: &Path, events: &mut dyn Events) -> Result<(), Error> {
    fs.lock_install(root)
        .map_err(|e| file_error(FileStep::Inspect, root, e))?;
    let dirs = fs
        .children(root)
        .map_err(|e| file_error(FileStep::Inspect, root, e))?;
    for work in dirs {
        if !work
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(TXN_PREFIX))
        {
            continue;
        }
        let relative = work.strip_prefix(root).map_err(|_| Error::Validate {
            path: work.display().to_string(),
        })?;
        fs.validate_path(root, &relative.to_string_lossy())
            .map_err(|e| file_error(FileStep::Validate, &work, e))?;
        let committed = fs
            .exists(&work.join("committed"))
            .map_err(|e| file_error(FileStep::Inspect, &work, e))?;
        if !committed
            && let Some(bytes) = fs
                .read_file(&work.join("journal.json"))
                .map_err(|e| file_error(FileStep::Inspect, &work, e))?
        {
            let journal: DiskJournal = serde_json::from_slice(&bytes)
                .map_err(|e| file_error(FileStep::Inspect, &work, io::Error::other(e)))?;
            for name in journal.original.iter().chain(&journal.incoming) {
                if name != RECORD_NAME {
                    validate_relative(name)?;
                }
                fs.validate_path(root, name)
                    .map_err(|e| file_error(FileStep::Validate, &root.join(name), e))?;
                fs.validate_path(&work.join("backup"), name)
                    .map_err(|e| file_error(FileStep::Validate, &work, e))?;
            }
            // A target with no original can only be ours when staging has moved.
            for name in &journal.incoming {
                if !journal
                    .original
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(name))
                    && !fs
                        .exists(&work.join("staging").join(name))
                        .map_err(|e| file_error(FileStep::Inspect, &work, e))?
                {
                    fs.remove_file(&root.join(name))
                        .map_err(|e| file_error(FileStep::Place, &root.join(name), e))?;
                }
            }
            for name in &journal.original {
                let backup = work.join("backup").join(name);
                if fs
                    .exists(&backup)
                    .map_err(|e| file_error(FileStep::Inspect, &backup, e))?
                {
                    fs.remove_file(&root.join(name))
                        .map_err(|e| file_error(FileStep::Place, &root.join(name), e))?;
                    fs.rename(&backup, &root.join(name))
                        .map_err(|e| file_error(FileStep::Backup, &backup, e))?;
                }
            }
        }
        if !committed {
            fs.write_file(&work.join("committed"), &mut b"recovered".as_slice())
                .map_err(|e| file_error(FileStep::WriteRecord, &work, e))?;
        }
        if let Err(error) = purge_completed(fs, &work) {
            events.emit(Event::Warning {
                phase: crate::engine::Phase::Init,
                plugin: "StaleTransactionCleanup",
                technical: format!("{}: {error}", work.display()),
            });
        }
    }
    Ok(())
}

/// Pending file transaction. The engine must call `rollback` or `commit` explicitly.
#[derive(Debug)]
pub struct Transaction {
    root: PathBuf,
    work: PathBuf,
    backed: Vec<String>,
    placed: Vec<String>,
    created: Vec<PathBuf>,
    owns_staging: bool,
    owns_backup: bool,
    old_files: Vec<String>,
}

/// File changes and record for one reversible operation.
pub struct ChangeSet<'a> {
    pub root: &'a Path,
    pub files: &'a [FileSpec],
    pub old_files: &'a [String],
    pub new_record: Option<&'a InstallRecord>,
}

impl Transaction {
    pub(crate) fn work(&self) -> &Path {
        &self.work
    }
    pub(crate) fn write_record(
        &self,
        fs: &mut dyn Fs,
        record: &InstallRecord,
    ) -> Result<(), Error> {
        let path = self.root.join(RECORD_NAME);
        let bytes = record
            .to_json()
            .map_err(|e| file_error(FileStep::EncodeRecord, &path, io::Error::other(e)))?;
        fs.write_file(&path, &mut bytes.as_slice())
            .map_err(|e| file_error(FileStep::WriteRecord, &path, e))
    }
    fn mkdirs(&mut self, fs: &mut dyn Fs, path: &Path) -> Result<(), Error> {
        let mut missing = Vec::new();
        let mut current = path;
        while !current.as_os_str().is_empty()
            && !fs
                .exists(current)
                .map_err(|source| file_error(FileStep::Inspect, current, source))?
        {
            missing.push(current.to_owned());
            let Some(parent) = current.parent() else {
                break;
            };
            current = parent;
        }
        for dir in missing.into_iter().rev() {
            fs.create_dir(&dir)
                .map_err(|source| file_error(FileStep::CreateDirectory, &dir, source))?;
            self.created.push(dir);
        }
        Ok(())
    }

    /// Stage, verify, back up, place files, and write the record, retaining the undo journal.
    /// `new_record == None` performs a reversible uninstall of `old_files`.
    pub fn apply(
        fs: &mut dyn Fs,
        payload: &mut dyn Payload,
        events: &mut dyn Events,
        change: ChangeSet<'_>,
    ) -> Result<Self, Error> {
        Self::apply_inner_plan(fs, payload, events, change, false)
    }
    pub(crate) fn apply_inner_plan(
        fs: &mut dyn Fs,
        payload: &mut dyn Payload,
        events: &mut dyn Events,
        change: ChangeSet<'_>,
        retain_record: bool,
    ) -> Result<Self, Error> {
        let ChangeSet {
            root,
            files,
            old_files,
            new_record,
        } = change;
        validate_set(files.iter().map(|f| f.path.as_str()))?;
        validate_set(old_files.iter().map(String::as_str))?;
        files
            .iter()
            .try_fold(0_u64, |total, file| total.checked_add(file.len))
            .ok_or(Error::TotalLength)?;
        if let Some(record) = new_record
            && record.installed_paths != files.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        {
            return Err(Error::Validate {
                path: RECORD_NAME.into(),
            });
        }
        let mut tx = Self {
            root: root.into(),
            work: PathBuf::new(),
            backed: vec![],
            placed: vec![],
            created: vec![],
            owns_staging: false,
            owns_backup: false,
            old_files: old_files.to_vec(),
        };
        if let Err(error) = tx.apply_inner(fs, payload, events, change, retain_record) {
            let failures = tx.rollback(fs, events);
            return Err(if failures.is_empty() {
                error
            } else {
                Error::Rollback {
                    original: Box::new(error),
                    failures,
                }
            });
        }
        Ok(tx)
    }

    fn apply_inner(
        &mut self,
        fs: &mut dyn Fs,
        payload: &mut dyn Payload,
        events: &mut dyn Events,
        change: ChangeSet<'_>,
        retain_record: bool,
    ) -> Result<(), Error> {
        let ChangeSet {
            files,
            old_files,
            new_record,
            ..
        } = change;
        for name in files
            .iter()
            .map(|f| f.path.as_str())
            .chain(old_files.iter().map(String::as_str))
            .chain((!retain_record).then_some(RECORD_NAME))
        {
            fs.validate_path(&self.root, name)
                .map_err(|source| file_error(FileStep::Validate, &self.root.join(name), source))?;
        }
        self.mkdirs(fs, &self.root.clone())?;
        fs.lock_install(&self.root)
            .map_err(|e| file_error(FileStep::Inspect, &self.root, e))?;
        self.work = fs
            .work_dir(&self.root)
            .map_err(|source| file_error(FileStep::CreateDirectory, &self.root, source))?;
        self.created.push(self.work.clone());
        self.mkdirs(fs, &self.work.join("staging"))?;
        self.owns_staging = true;
        self.mkdirs(fs, &self.work.join("backup"))?;
        self.owns_backup = true;
        let total = files.iter().map(|f| f.len).sum();
        let mut completed = 0;
        for (index, spec) in files.iter().enumerate() {
            if events.cancelled() {
                return Err(Error::Cancelled);
            }
            let path = self.work.join("staging").join(&spec.path);
            self.mkdirs(fs, path.parent().expect("staged parent"))?;
            let output = fs
                .create_file(&path)
                .map_err(|source| file_error(FileStep::Extract, &path, source))?;
            let detail = Detail::Copying {
                file: spec.path.clone(),
                done: 0,
                len: spec.len,
                index: index + 1,
                total: files.len(),
            };
            // The step starts before its first file, so the log reads in order.
            events.emit(Event::Progress {
                step: StepKind::CopyFiles,
                done: completed,
                total,
                detail: detail.clone(),
            });
            events.emit(Event::FileStarted {
                file: spec.path.clone(),
                len: spec.len,
            });
            let mut writer = VerifiedWriter {
                inner: output,
                hash: Sha256::new(),
                count: 0,
                limit: spec.len,
                completed,
                total,
                events,
                detail,
            };
            if let Err(source) = payload.extract(index, &mut writer) {
                drop(writer);
                return Err(if events.cancelled() {
                    Error::Cancelled
                } else {
                    file_error(FileStep::Extract, &path, source)
                });
            }
            writer
                .flush()
                .map_err(|source| file_error(FileStep::Extract, &path, source))?;
            if writer.count != spec.len
                || <[u8; 32]>::from(writer.hash.clone().finalize()) != spec.sha256
            {
                return Err(Error::Verify {
                    path: spec.path.clone(),
                });
            }
            drop(writer);
            events.emit(Event::FileExtracted {
                file: spec.path.clone(),
                len: spec.len,
            });
            completed += spec.len;
        }
        // Serialize before moving any old file; codec failures must leave the old install intact.
        if let Some(record) = new_record {
            payload.finish().map_err(|source| {
                file_error(FileStep::FinishPayload, &self.work.join("staging"), source)
            })?;
            let path = self.work.join("staging").join(RECORD_NAME);
            let bytes = record
                .to_json()
                .map_err(io::Error::other)
                .map_err(|source| file_error(FileStep::EncodeRecord, &path, source))?;
            fs.write_file(&path, &mut bytes.as_slice())
                .map_err(|source| file_error(FileStep::WriteRecord, &path, source))?;
        }
        let mut affected = BTreeMap::new();
        // Retain the OLD spelling for rollback when only capitalization changes.
        for name in old_files
            .iter()
            .map(String::as_str)
            .chain(files.iter().map(|f| f.path.as_str()))
            .chain((!retain_record).then_some(RECORD_NAME))
        {
            affected
                .entry(name.to_lowercase())
                .or_insert_with(|| name.to_owned());
        }
        let affected: Vec<_> = affected.into_values().collect();
        let mut original = Vec::new();
        for name in &affected {
            if fs
                .exists(&self.root.join(name))
                .map_err(|e| file_error(FileStep::Inspect, &self.root.join(name), e))?
            {
                original.push(name.clone());
            }
        }
        let journal = DiskJournal {
            transaction_id: self
                .work
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            original,
            incoming: files
                .iter()
                .map(|f| f.path.clone())
                .chain(new_record.map(|_| RECORD_NAME.into()))
                .collect(),
        };
        let bytes = serde_json::to_vec(&journal)
            .map_err(|e| file_error(FileStep::WriteRecord, &self.work, io::Error::other(e)))?;
        fs.write_file(&self.work.join("journal.json"), &mut bytes.as_slice())
            .map_err(|e| file_error(FileStep::WriteRecord, &self.work, e))?;
        for name in affected {
            if events.cancelled() {
                return Err(Error::Cancelled);
            }
            let from = self.root.join(&name);
            if fs
                .exists(&from)
                .map_err(|source| file_error(FileStep::Inspect, &from, source))?
            {
                let to = self.work.join("backup").join(&name);
                self.mkdirs(fs, to.parent().expect("backup parent"))?;
                fs.rename(&from, &to)
                    .map_err(|source| file_error(FileStep::Backup, &from, source))?;
                self.backed.push(name);
            }
        }
        for name in files
            .iter()
            .map(|f| f.path.as_str())
            .chain(new_record.map(|_| RECORD_NAME))
        {
            if events.cancelled() {
                return Err(Error::Cancelled);
            }
            let to = self.root.join(name);
            self.mkdirs(fs, to.parent().expect("installed parent"))?;
            fs.rename(&self.work.join("staging").join(name), &to)
                .map_err(|source| file_error(FileStep::Place, &to, source))?;
            self.placed.push(name.into());
        }
        Ok(())
    }

    /// Undo in reverse order. Preserve the backup directory if any restoration fails.
    pub fn rollback(self, fs: &mut dyn Fs, events: &mut dyn Events) -> Vec<RecoveryFailure> {
        events.emit(Event::Progress {
            step: StepKind::Rollback,
            done: 0,
            total: 0,
            detail: Detail::None,
        });
        let mut failures = Vec::new();
        for name in self.placed.iter().rev() {
            let path = self.root.join(name);
            if let Err(source) = fs.remove_file(&path) {
                failures.push(RecoveryFailure { path, source });
            }
        }
        for name in self.backed.iter().rev() {
            let path = self.root.join(name);
            if let Err(source) = fs.rename(&self.work.join("backup").join(name), &path) {
                failures.push(RecoveryFailure { path, source });
            }
        }
        if failures.is_empty()
            && !self.work.as_os_str().is_empty()
            && let Err(source) =
                fs.write_file(&self.work.join("committed"), &mut b"recovered".as_slice())
        {
            failures.push(RecoveryFailure {
                path: self.work.clone(),
                source,
            });
        }
        if self.owns_staging {
            let path = self.work.join("staging");
            if let Err(source) = fs.remove_tree(&path) {
                failures.push(RecoveryFailure { path, source });
            }
        }
        if self.owns_backup && failures.is_empty() {
            let path = self.work.join("backup");
            if let Err(source) = fs.remove_tree(&path) {
                failures.push(RecoveryFailure { path, source });
            }
        }
        if failures.is_empty()
            && !self.work.as_os_str().is_empty()
            && let Err(source) = fs.remove_tree(&self.work)
        {
            failures.push(RecoveryFailure {
                path: self.work.clone(),
                source,
            });
        }
        for path in self.created.iter().rev() {
            if let Err(source) = fs.remove_empty_dir(path) {
                failures.push(RecoveryFailure {
                    path: path.clone(),
                    source,
                });
            }
        }
        failures
    }

    /// Persist commit decision before any backup is deleted. On failure caller rolls back.
    pub fn mark_committed(&self, fs: &mut dyn Fs) -> Result<(), Error> {
        fs.write_file(&self.work.join("committed"), &mut b"committed".as_slice())
            .map_err(|e| file_error(FileStep::WriteRecord, &self.work, e))
    }

    /// Commit point. Cleanup errors are warnings, never a promise to restore deleted backups.
    pub fn commit(self, fs: &mut dyn Fs) -> Vec<RecoveryFailure> {
        let mut failures = Vec::new();
        if let Err(source) = purge_completed(fs, &self.work) {
            failures.push(RecoveryFailure {
                path: self.work.clone(),
                source,
            });
        }
        let mut directories = BTreeSet::from([self.root.clone()]);
        for name in &self.old_files {
            let path = self.root.join(name);
            let mut parent = path.parent();
            while let Some(p) = parent {
                if !p.starts_with(&self.root) {
                    break;
                }
                directories.insert(p.to_owned());
                if p == self.root {
                    break;
                }
                parent = p.parent();
            }
        }
        for path in directories.into_iter().rev() {
            if let Err(source) = fs.remove_empty_dir(&path) {
                failures.push(RecoveryFailure { path, source });
            }
        }
        failures
    }
}

struct VerifiedWriter<'a> {
    inner: Box<dyn Write + 'a>,
    hash: Sha256,
    count: u64,
    limit: u64,
    completed: u64,
    total: u64,
    events: &'a mut dyn Events,
    detail: Detail,
}

impl Write for VerifiedWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.events.cancelled() {
            return Err(io::Error::other("installation cancelled"));
        }
        if buf.len() as u64 > self.limit - self.count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "payload entry exceeds manifest length",
            ));
        }
        let n = self.inner.write(buf)?;
        self.count += n as u64;
        self.hash.update(&buf[..n]);
        if let Detail::Copying { done, .. } = &mut self.detail {
            *done = self.count;
        }
        self.events.emit(Event::Progress {
            step: StepKind::CopyFiles,
            done: self.completed + self.count,
            total: self.total,
            detail: self.detail.clone(),
        });
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
