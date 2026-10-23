//! JSON install record and inputs for taking over an older NSIS installation.

use serde::{Deserialize, Serialize};
use snafu::{ResultExt, Snafu};

use crate::{EntryKind, InstallManifest, manifest, placeholder::FORMAT_VERSION};

/// Name reserved for the engine's install record.
pub const INSTALL_RECORD_NAME: &str = "install-manifest.json";

/// Files owned by one installation; unrecorded user files must survive uninstall.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    /// JSON record format version.
    pub format_version: u16,
    /// Installed product version.
    pub product_version: String,
    /// Installed file paths relative to the install directory.
    pub installed_paths: Vec<String>,
}

/// Consumer-supplied file names for NSIS takeover; no filesystem access here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownNsisFileSet {
    /// Main executable, including `.exe` (possibly an older name from registry).
    pub main_binary_name: String,
    /// Installed sidecar names without target triple suffixes.
    pub external_binaries: Vec<String>,
    /// Resolved relative resource file names, preserving directory layout.
    pub resources: Vec<String>,
    /// Known fixed-runtime files under `WebView2/`, if applicable.
    pub fixed_webview2_files: Vec<String>,
}

/// Record parsing and validation failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("cannot decode install record: {source}"))]
    Decode { source: serde_json::Error },
    #[snafu(display("cannot encode install record: {source}"))]
    Encode { source: serde_json::Error },
    #[snafu(display("unsupported install record version {version}"))]
    ReadVersion { version: u16 },
    #[snafu(display("invalid install record paths: {source}"))]
    ValidatePaths { source: manifest::Error },
}

impl InstallRecord {
    /// Record only installed entries, excluding auxiliary bootstrapper/license.
    pub fn from_manifest(manifest: &InstallManifest) -> Result<Self, Error> {
        manifest.validate().context(ValidatePathsSnafu)?;
        Self::new(
            manifest.version.clone(),
            manifest
                .entries
                .iter()
                .filter(|entry| entry.kind == EntryKind::InstalledFile)
                .map(|entry| entry.path.clone())
                .collect(),
        )
    }

    /// Build a validated current-version record.
    pub fn new(product_version: String, installed_paths: Vec<String>) -> Result<Self, Error> {
        let record = Self {
            format_version: FORMAT_VERSION,
            product_version,
            installed_paths,
        };
        record.validate()?;
        Ok(record)
    }

    /// Construct the old file set without calling the old uninstaller.
    pub fn from_known_nsis(
        product_version: String,
        files: KnownNsisFileSet,
    ) -> Result<Self, Error> {
        let mut paths = vec![files.main_binary_name, "uninstall.exe".to_owned()];
        paths.extend(files.external_binaries);
        paths.extend(files.resources);
        paths.extend(files.fixed_webview2_files);
        // The current resources can also explicitly contain WebView2 files.
        paths.sort();
        paths.dedup();
        Self::new(product_version, paths)
    }

    /// Reject unknown versions and unsafe or ambiguous Windows paths.
    pub fn validate(&self) -> Result<(), Error> {
        if self.format_version != FORMAT_VERSION {
            return Err(Error::ReadVersion {
                version: self.format_version,
            });
        }
        manifest::validate_paths(self.installed_paths.iter().map(String::as_str))
            .context(ValidatePathsSnafu)
    }

    /// Decode and validate an untrusted on-disk record.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        let record: Self = serde_json::from_slice(bytes).context(DecodeSnafu)?;
        record.validate()?;
        Ok(record)
    }

    /// Produce human-readable JSON after validating the record.
    pub fn to_json(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        serde_json::to_vec_pretty(self).context(EncodeSnafu)
    }
}
