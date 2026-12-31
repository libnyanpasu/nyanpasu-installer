//! JSON install record and inputs for taking over an older NSIS installation.

use serde::{Deserialize, Serialize};
use snafu::{ResultExt, Snafu};

use crate::{EntryKind, InstallManifest, InstallerOptions, manifest};

/// Name reserved for the engine's install record.
pub const INSTALL_RECORD_NAME: &str = "install-manifest.json";

/// Record layout is independent of the payload locator version.
pub const RECORD_VERSION: u16 = 3;

/// Actual installed scope (unlike the bundle's allowed scopes).
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::EnumIter,
    strum::Display,
)]
pub enum Scope {
    #[default]
    CurrentUser,
    AllUsers,
}

/// Never infer ownership from the CLI preference alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Receipts {
    pub cli_in_path: Option<bool>,
    pub path_owned: bool,
    pub path_observed: bool,
    pub autostart_owned: bool,
}
/// Files owned by one installation; unrecorded user files must survive uninstall.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    /// JSON record format version.
    pub format_version: u16,
    /// Installed product version.
    pub product_version: String,
    /// Product display name and uninstall registry key.
    pub product_name: String,
    /// Shortcut AUMID.
    pub identifier: String,
    /// Registry manufacturer and publisher.
    pub manufacturer: String,
    /// Main executable, including extension.
    pub main_binary_name: String,
    /// Actual selected scope.
    pub scope: Scope,
    /// All plugin options required by the bare uninstaller.
    pub installer: InstallerOptions,
    /// Installed file paths relative to the install directory.
    pub installed_paths: Vec<String>,
    #[serde(default)]
    pub fixed_webview: Option<bool>,
    #[serde(default)]
    pub instance: String,
    #[serde(default)]
    pub hashes: std::collections::BTreeMap<String, [u8; 32]>,
    #[serde(default)]
    pub receipts: Receipts,
    #[serde(default)]
    pub extensions: Vec<serde_json::Value>,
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
    #[snafu(display("invalid record instance or inventory"))]
    Inventory,
    #[snafu(display("cannot decode install record: {source}"))]
    Decode { source: serde_json::Error },
    #[snafu(display("cannot encode install record: {source}"))]
    Encode { source: serde_json::Error },
    #[snafu(display("unsupported install record version {version}"))]
    ReadVersion { version: u64 },
    #[snafu(display("invalid install record paths: {source}"))]
    ValidatePaths { source: manifest::Error },
}

/// Shared construction path for a payload manifest and the resolved engine plan.
pub struct RecordIdentity {
    pub product_version: String,
    pub product_name: String,
    pub identifier: String,
    pub manufacturer: String,
    pub main_binary_name: String,
    pub scope: Scope,
    pub fixed_webview: bool,
    pub installer: InstallerOptions,
}
impl RecordIdentity {
    pub fn inventory(
        self,
        directory: &std::path::Path,
        files: impl IntoIterator<Item = (String, [u8; 32])>,
    ) -> InstallRecord {
        let Self {
            product_version,
            product_name,
            identifier,
            manufacturer,
            main_binary_name,
            scope,
            fixed_webview,
            installer,
        } = self;
        let (installed_paths, hashes) = files
            .into_iter()
            .map(|(path, hash)| (path.clone(), (path, hash)))
            .unzip();
        InstallRecord {
            format_version: RECORD_VERSION,
            instance: InstallRecord::instance_id(&identifier, scope, directory),
            product_version,
            product_name,
            identifier,
            manufacturer,
            main_binary_name,
            scope,
            fixed_webview: Some(fixed_webview),
            installer,
            installed_paths,
            hashes,
            receipts: Default::default(),
            extensions: vec![],
        }
    }
}
impl InstallRecord {
    /// Record only installed entries, excluding auxiliary bootstrapper/license.
    pub fn from_manifest(
        manifest: &InstallManifest,
        scope: Scope,
        directory: &std::path::Path,
    ) -> Result<Self, Error> {
        manifest.validate().context(ValidatePathsSnafu)?;
        let record = RecordIdentity {
            product_version: manifest.version.clone(),
            product_name: manifest.product_name.clone(),
            identifier: manifest.identifier.clone(),
            manufacturer: manifest.manufacturer.clone(),
            main_binary_name: manifest.main_binary_name.clone(),
            scope,
            fixed_webview: manifest.webview2 == crate::WebView2Mode::Fixed,
            installer: manifest.installer.clone(),
        }
        .inventory(
            directory,
            manifest
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::InstalledFile)
                .map(|e| (e.path.clone(), e.sha256))
                .chain(
                    manifest
                        .uninstaller
                        .map(|u| (crate::uninstaller::PATH.into(), u.sha256)),
                ),
        );
        record.validate()?;
        Ok(record)
    }

    pub fn instance_id(identifier: &str, scope: Scope, dir: &std::path::Path) -> String {
        format!("{identifier}:{scope}:{}", dir.display())
    }
    pub fn matches_directory(&self, dir: &std::path::Path) -> bool {
        let normalize = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_lowercase();
        self.format_version == 2
            || normalize(&self.instance)
                == normalize(&Self::instance_id(&self.identifier, self.scope, dir))
    }
    /// Reject unknown versions and unsafe or ambiguous Windows paths.
    pub fn validate(&self) -> Result<(), Error> {
        if !(2..=RECORD_VERSION).contains(&self.format_version) {
            return Err(Error::ReadVersion {
                version: self.format_version.into(),
            });
        }
        if self.format_version >= 3
            && (self
                .instance
                .strip_prefix(&format!("{}:{}:", self.identifier, self.scope))
                .is_none_or(|d| d.trim().is_empty())
                || self.fixed_webview.is_none()
                || self.hashes.len() != self.installed_paths.len()
                || !self
                    .installed_paths
                    .iter()
                    .all(|p| self.hashes.contains_key(p))
                || !self.hashes.contains_key(&self.main_binary_name))
        {
            return Err(Error::Inventory);
        }
        manifest::validate_identity(
            &self.product_name,
            &self.manufacturer,
            &self.identifier,
            &self.main_binary_name,
            &self.installer,
        )
        .context(ValidatePathsSnafu)?;
        manifest::validate_paths(self.installed_paths.iter().map(String::as_str))
            .context(ValidatePathsSnafu)
    }

    /// Decode and validate an untrusted on-disk record.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct Header {
            format_version: u64,
        }
        let Header { format_version } = serde_json::from_slice(bytes).context(DecodeSnafu)?;
        if format_version > u64::from(RECORD_VERSION) {
            return Err(Error::ReadVersion {
                version: format_version,
            });
        }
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

impl KnownNsisFileSet {
    /// One shared known-set helper, including old main name and uninstaller.
    pub fn paths(self) -> Vec<String> {
        let mut paths = std::collections::BTreeMap::new();
        for path in [self.main_binary_name, "uninstall.exe".into()]
            .into_iter()
            .chain(self.external_binaries)
            .chain(self.resources)
            .chain(self.fixed_webview2_files)
        {
            paths.entry(path.to_lowercase()).or_insert(path);
        }
        paths.into_values().collect()
    }
}
