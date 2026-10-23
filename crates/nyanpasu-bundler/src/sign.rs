//! Argument-based Authenticode command templates, deliberately without a shell.

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use snafu::{ResultExt, Snafu};

/// A parsed signing command. Substitution happens after tokenisation, so spaces
/// or shell metacharacters in file paths cannot create additional arguments.
#[derive(Clone, Debug)]
pub struct SignCommand {
    args: Vec<String>,
}

/// Template parsing and signer process failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display(
        "sign command must be a quoted argument list containing {{file}}: {template:?}"
    ))]
    ParseTemplate { template: String },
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
        let args = shlex::split(template)
            .filter(|args| {
                !args.is_empty()
                    && !args[0].contains("{file}")
                    && args.iter().any(|arg| arg.contains("{file}"))
            })
            .ok_or_else(|| Error::ParseTemplate {
                template: template.to_owned(),
            })?;
        Ok(Self { args })
    }

    /// Expanded program and arguments, useful for reviewing the exact invocation.
    pub fn expand(&self, file: &Path) -> Result<Vec<String>, Error> {
        let file_text = file.to_str().ok_or_else(|| Error::EncodePath {
            file: file.to_owned(),
        })?;
        Ok(self
            .args
            .iter()
            .map(|arg| arg.replace("{file}", file_text))
            .collect())
    }

    /// Run the signer and require success. This is executable signing only;
    /// updater/minisign signatures remain the application's release task.
    pub fn run(&self, file: &Path) -> Result<(), Error> {
        let args = self.expand(file)?;
        let status = Command::new(&args[0])
            .args(&args[1..])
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
