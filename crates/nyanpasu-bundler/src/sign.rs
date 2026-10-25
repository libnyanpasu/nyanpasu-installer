//! Argument-based Authenticode command templates, deliberately without a shell.
//!
//! The bundler signs in two rounds: the installed executables (the app, its
//! sidecars and the uninstaller), then the setup built from them. A template
//! either runs once per file, with `{file}` and optionally `{role}`, or once per
//! round with `{list}`: a UTF-8 file of `role<TAB>path` lines, for a signer that
//! submits several files in one request (SignPath, for example). Either way the
//! signer replaces each file with its signed version in place.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

use snafu::{ResultExt, Snafu};

/// What a file is, so one signer can treat them differently, for example with
/// a separate signing policy for the setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The application's main executable.
    App,
    /// A sidecar from `externalBin`.
    Sidecar,
    /// Another installed file, from `resources`.
    Resource,
    /// The bare stub installed as `uninstall.exe`, which also heads the setup.
    Uninstaller,
    /// The finished setup.
    Setup,
}

impl Role {
    /// The name `{role}`, `NYANPASU_SIGN_ROLE` and `{list}` lines use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Sidecar => "sidecar",
            Self::Resource => "resource",
            Self::Uninstaller => "uninstaller",
            Self::Setup => "setup",
        }
    }
}

/// Whether a file already carries an Authenticode signature, which signing would
/// replace: a vendor's, for files we do not build. Only PE images carry one.
pub fn is_signed(bytes: &[u8]) -> object::Result<bool> {
    use object::{
        pe::IMAGE_DIRECTORY_ENTRY_SECURITY,
        read::pe::{PeFile32, PeFile64},
    };
    Ok(match object::FileKind::parse(bytes) {
        Ok(object::FileKind::Pe32) => PeFile32::parse(bytes)?
            .data_directory(IMAGE_DIRECTORY_ENTRY_SECURITY)
            .is_some(),
        Ok(object::FileKind::Pe64) => PeFile64::parse(bytes)?
            .data_directory(IMAGE_DIRECTORY_ENTRY_SECURITY)
            .is_some(),
        _ => false,
    })
}

/// A parsed signing command. Substitution happens after tokenisation, so spaces
/// or shell metacharacters in file paths cannot create additional arguments.
#[derive(Clone, Debug)]
pub struct SignCommand {
    args: Vec<String>,
    /// `{list}`: once per round instead of once per file.
    batch: bool,
}

/// Template parsing and signer process failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display(
        "sign command must be a quoted argument list containing {{file}} or {{list}}, not both, with {{role}} only beside {{file}}: {template:?}"
    ))]
    ParseTemplate { template: String },
    #[snafu(display("cannot write the signing list {file:?}: {source}"))]
    WriteList { file: PathBuf, source: io::Error },
    #[snafu(display("cannot run signer {program:?} for {file:?}: {source}"))]
    Run {
        program: String,
        file: PathBuf,
        source: io::Error,
    },
    #[snafu(display("signer {program:?} failed for {file:?} with exit code {code:?}"))]
    CheckStatus {
        program: String,
        file: PathBuf,
        code: Option<i32>,
    },
    #[snafu(display("signing path is not UTF-8: {file:?}"))]
    EncodePath { file: PathBuf },
}

impl SignCommand {
    /// Parse shell-style quotes, without executing a shell. Quote literal Windows
    /// executable paths, for example `'C:\Program Files\signer.exe' sign '{file}'`.
    pub fn parse(template: &str) -> Result<Self, Error> {
        let invalid = || Error::ParseTemplate {
            template: template.to_owned(),
        };
        let args = shlex::split(template)
            .filter(|args| !args.is_empty())
            .ok_or_else(invalid)?;
        let has = |placeholder: &str| args.iter().any(|arg| arg.contains(placeholder));
        let in_program = ["{file}", "{list}", "{role}"]
            .iter()
            .any(|placeholder| args[0].contains(placeholder));
        let batch = match (has("{file}"), has("{list}")) {
            (true, false) => false,
            (false, true) if !has("{role}") => true,
            _ => return Err(invalid()),
        };
        if in_program {
            return Err(invalid());
        }
        Ok(Self { args, batch })
    }

    /// Expanded program and arguments for one file, useful for reviewing the exact
    /// invocation; a `{list}` template expands with the list's path instead.
    pub fn expand(&self, file: &Path, role: Role) -> Result<Vec<String>, Error> {
        let file_text = file.to_str().ok_or_else(|| Error::EncodePath {
            file: file.to_owned(),
        })?;
        let placeholder = if self.batch { "{list}" } else { "{file}" };
        Ok(self
            .args
            .iter()
            .map(|arg| {
                arg.replace(placeholder, file_text)
                    .replace("{role}", role.as_str())
            })
            .collect())
    }

    /// Sign one round of files and require success. This is executable signing
    /// only; updater/minisign signatures remain the application's release task.
    pub fn run(&self, files: &[(PathBuf, Role)]) -> Result<(), Error> {
        if files.is_empty() {
            return Ok(());
        }
        if !self.batch {
            for (file, role) in files {
                self.invoke(file, *role, &[("NYANPASU_SIGN_ROLE", role.as_str())])?;
            }
            return Ok(());
        }
        let list = tempfile::Builder::new()
            .prefix("nyanpasu-sign-")
            .suffix(".txt")
            .tempfile()
            .context(WriteListSnafu {
                file: std::env::temp_dir(),
            })?;
        let mut lines = String::new();
        for (file, role) in files {
            let path = file.to_str().ok_or_else(|| Error::EncodePath {
                file: file.to_owned(),
            })?;
            lines.push_str(&format!("{}\t{path}\n", role.as_str()));
        }
        list.as_file()
            .write_all(lines.as_bytes())
            .context(WriteListSnafu { file: list.path() })?;
        self.invoke(list.path(), files[0].1, &[])
    }

    fn invoke(&self, file: &Path, role: Role, env: &[(&str, &str)]) -> Result<(), Error> {
        let args = self.expand(file, role)?;
        let status = Command::new(&args[0])
            .args(&args[1..])
            .envs(env.iter().copied())
            .status()
            .context(RunSnafu {
                program: &args[0],
                file,
            })?;
        if !status.success() {
            return Err(Error::CheckStatus {
                program: args[0].clone(),
                file: file.to_owned(),
                code: status.code(),
            });
        }
        Ok(())
    }
}
