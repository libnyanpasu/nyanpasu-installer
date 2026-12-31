//! Tauri-compatible sidecar and resource destination mapping.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use nyanpasu_installer_format::{EntryKind, manifest};
use snafu::{ResultExt, Snafu};

use crate::config::{PackageManifest, Resources};

/// Source file and portable payload destination.
#[derive(Clone, Debug)]
pub struct SourceFile {
    /// On-disk packaging input, never modified by the bundler.
    pub source: PathBuf,
    /// Validated `/`-separated destination.
    pub destination: String,
    /// Installed or auxiliary role.
    pub kind: EntryKind,
}

/// Collection failures retain the input path or glob.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("cannot inspect packaging input {path:?}: {source}"))]
    Inspect { path: PathBuf, source: io::Error },
    #[snafu(display("input is not a regular file/directory, or is a symlink: {path:?}"))]
    CheckType { path: PathBuf },
    #[snafu(display("cannot enumerate resource directory {path:?}: {source}"))]
    ReadDirectory { path: PathBuf, source: io::Error },
    #[snafu(display("invalid resource glob {pattern}: {source}"))]
    ParseGlob {
        pattern: String,
        source: glob::PatternError,
    },
    #[snafu(display("cannot enumerate resource glob {pattern}: {source}"))]
    ExpandGlob {
        pattern: String,
        source: glob::GlobError,
    },
    #[snafu(display("resource glob matched no files: {pattern}"))]
    MatchGlob { pattern: String },
    #[snafu(display("cannot encode resource path as UTF-8: {path:?}"))]
    EncodePath { path: PathBuf },
    #[snafu(display("invalid payload destinations: {source}"))]
    ValidatePaths { source: manifest::Error },
    #[snafu(display("payload destination is reserved by the engine: {path}"))]
    ReservedPath { path: String },
    #[snafu(display(
        "fixed WebView2 runtime requires a matching msedgewebview2.exe in the runtime root: {path:?}"
    ))]
    ValidateRuntime { path: PathBuf },
}

/// Append the target triple and `.exe`, then install the sidecar's base filename.
/// Matches Tauri's `external_binaries` and `Settings::copy_binaries` rules.
pub fn external_binary(base: &str, target: &str, config_dir: &Path) -> Result<SourceFile, Error> {
    let base = base.replace('\\', "/");
    let name = Path::new(&base)
        .file_name()
        .ok_or_else(|| Error::EncodePath {
            path: base.clone().into(),
        })?;
    let destination = format!("{}.exe", name.to_string_lossy());
    Ok(SourceFile {
        source: config_dir.join(format!("{base}-{target}.exe")),
        destination,
        kind: EntryKind::InstalledFile,
    })
}

/// Tauri encodes parent components as `_up_` and roots as `_root_`.
pub fn resource_relpath(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::CurDir => {}
            Component::RootDir => result.push("_root_"),
            Component::ParentDir => result.push("_up_"),
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

fn portable(path: &Path) -> Result<String, Error> {
    path.to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| Error::EncodePath {
            path: path.to_owned(),
        })
}

pub(crate) fn inspect(path: &Path) -> Result<fs::Metadata, Error> {
    let metadata = fs::symlink_metadata(path).context(InspectSnafu { path })?;
    if metadata.file_type().is_symlink() || (!metadata.is_file() && !metadata.is_dir()) {
        return Err(Error::CheckType {
            path: path.to_owned(),
        });
    }
    Ok(metadata)
}

fn walk(
    source: &Path,
    destination: &Path,
    kind: EntryKind,
    files: &mut Vec<SourceFile>,
) -> Result<(), Error> {
    if inspect(source)?.is_dir() {
        let mut children = fs::read_dir(source)
            .context(ReadDirectorySnafu { path: source })?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()
            .context(ReadDirectorySnafu { path: source })?;
        children.sort();
        for child in children {
            walk(
                &child,
                &destination.join(child.file_name().unwrap()),
                kind,
                files,
            )?;
        }
    } else {
        files.push(SourceFile {
            source: source.to_owned(),
            destination: portable(destination)?,
            kind,
        });
    }
    Ok(())
}

fn resource_pattern(
    config_dir: &Path,
    pattern: &str,
    dest: Option<&str>,
    files: &mut Vec<SourceFile>,
) -> Result<(), Error> {
    let pattern = pattern.replace('\\', "/");
    let relative = Path::new(&pattern);
    let source = config_dir.join(relative);
    let mapped = dest.map(|s| resource_relpath(Path::new(&s.replace('\\', "/"))));
    if pattern.contains(['*', '?', '[']) {
        let absolute_pattern = if relative.is_absolute() {
            pattern.clone()
        } else {
            format!(
                "{}/{}",
                glob::Pattern::escape(&portable(config_dir)?),
                pattern
            )
        };
        let paths = glob::glob(&absolute_pattern).context(ParseGlobSnafu { pattern: &pattern })?;
        let before = files.len();
        for path in paths {
            let path = path.context(ExpandGlobSnafu { pattern: &pattern })?;
            if inspect(&path)?.is_dir() {
                continue;
            }
            let destination = if let Some(dest) = &mapped {
                dest.join(path.file_name().unwrap())
            } else if relative.is_absolute() {
                resource_relpath(&path)
            } else {
                // Preserve the configured spelling, rather than introducing the
                // absolute config directory into the installed resource layout.
                let suffix = path.strip_prefix(config_dir).unwrap_or(&path);
                resource_relpath(suffix)
            };
            walk(&path, &destination, EntryKind::InstalledFile, files)?;
        }
        if before == files.len() {
            return Err(Error::MatchGlob { pattern });
        }
    } else {
        let metadata = inspect(&source)?;
        let destination = match mapped {
            Some(dest) if dest.as_os_str().is_empty() && metadata.is_file() => {
                PathBuf::from(source.file_name().unwrap())
            }
            Some(dest) => dest,
            None => resource_relpath(relative),
        };
        walk(&source, &destination, EntryKind::InstalledFile, files)?;
    }
    Ok(())
}

/// Collect and validate all app files. The uninstaller is supplied separately
/// after signing the bare stub; fixed-runtime files always live under `WebView2/`.
pub fn collect(
    config: &PackageManifest,
    config_dir: &Path,
    app_dir: &Path,
    target: &str,
    fixed: Option<&Path>,
    bootstrapper: Option<&Path>,
) -> Result<Vec<SourceFile>, Error> {
    let mut files = vec![SourceFile {
        source: app_dir.join(config.executable.clone()),
        destination: config.executable.clone(),
        kind: EntryKind::InstalledFile,
    }];
    for base in &config.tauri_sidecars {
        files.push(external_binary(base, target, config_dir)?);
    }
    match &config.resources {
        Some(Resources::List(patterns)) => {
            for pattern in patterns {
                resource_pattern(config_dir, pattern, None, &mut files)?;
            }
        }
        Some(Resources::Map(patterns)) => {
            for (pattern, dest) in patterns {
                resource_pattern(config_dir, pattern, Some(dest), &mut files)?;
            }
        }
        None => {}
    }
    if let Some(fixed) = fixed {
        if !inspect(fixed)?.is_dir() {
            return Err(Error::ValidateRuntime {
                path: fixed.to_owned(),
            });
        }
        let before = files.len();
        walk(
            fixed,
            Path::new("WebView2"),
            EntryKind::InstalledFile,
            &mut files,
        )?;
        if before == files.len()
            || !nyanpasu_installer_format::fixed_runtime(fixed, target.split('-').next().unwrap())
                .context(InspectSnafu { path: fixed })?
        {
            return Err(Error::ValidateRuntime {
                path: fixed.to_owned(),
            });
        }
    }
    if let Some(source) = bootstrapper {
        files.push(SourceFile {
            source: source.to_owned(),
            destination: ".nyanpasu-aux/MicrosoftEdgeWebview2Setup.exe".into(),
            kind: EntryKind::WebView2Bootstrapper,
        });
    }
    if let Some(license) = &config.license_file {
        files.push(SourceFile {
            source: config_dir.join(license),
            destination: ".nyanpasu-aux/license.txt".into(),
            kind: EntryKind::License,
        });
    }
    for file in &files {
        if !inspect(&file.source)?.is_file() {
            return Err(Error::CheckType {
                path: file.source.clone(),
            });
        }
        let first = file.destination.split('/').next().unwrap().to_lowercase();
        if matches!(
            first.as_str(),
            "uninstall.exe"
                | "install-manifest.json"
                | ".nyanpasu-staging"
                | ".nyanpasu-backup"
                | ".nyanpasu-installer.lock"
        ) || first.starts_with(".nyanpasu-txn-")
        {
            return Err(Error::ReservedPath {
                path: file.destination.clone(),
            });
        }
    }
    manifest::validate_paths(files.iter().map(|f| f.destination.as_str()))
        .context(ValidatePathsSnafu)?;
    Ok(files)
}
