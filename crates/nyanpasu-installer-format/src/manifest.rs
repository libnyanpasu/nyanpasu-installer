//! Portable, versioned product metadata and safe Windows-relative file names.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use snafu::Snafu;
use strum::{EnumIter, FromRepr, VariantArray};

use crate::placeholder::FORMAT_VERSION;

/// Permitted installation scopes, using Tauri's NSIS spelling in JSON.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    EnumIter,
    VariantArray,
    FromRepr,
)]
#[repr(u8)]
pub enum InstallMode {
    /// Current user only (Tauri default).
    #[default]
    #[serde(rename = "currentUser")]
    CurrentUser = 0,
    /// All users only.
    #[serde(rename = "perMachine")]
    PerMachine = 1,
    /// Let the user choose the scope.
    #[serde(rename = "both")]
    Both = 2,
}

/// Runtime source selected when packing.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumIter, VariantArray, FromRepr,
)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
#[derive(strum::EnumString, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub enum WebView2Mode {
    /// Auxiliary bootstrapper included in the payload.
    Embed = 0,
    /// Core downloads a bootstrapper at runtime.
    Download = 1,
    /// Runtime files installed under `WebView2/`.
    Fixed = 2,
    None = 3,
}

/// Determines whether an entry belongs in the install record.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumIter, VariantArray, FromRepr,
)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum EntryKind {
    /// A file installed into the application directory.
    InstalledFile = 0,
    /// A bootstrapper staged only for execution.
    WebView2Bootstrapper = 1,
    /// License displayed by the wizard, not an installed file.
    License = 2,
    /// Microsoft Visual C++ redistributable; never installed as an app file.
    VcRedist = 3,
}

/// Product-specific plugin options from `installer.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct InstallerOptions {
    /// Processes eligible for shutdown.
    #[serde(default)]
    pub processes: ProcessOptions,
    /// Absent means neither service plugin runs.
    pub service: Option<ServiceOptions>,
    /// Known Folder placeholders remain unresolved until runtime.
    #[serde(default)]
    pub app_data: AppDataOptions,
    /// Runtime-created registrations removed on ordinary uninstall.
    #[serde(default)]
    pub integrations: IntegrationOptions,
    /// Ownership rules for default-LAN WinINet proxy cleanup.
    #[serde(default)]
    pub system_proxy: SystemProxyOptions,
}

/// Optional runtime integration names; absent values disable cleanup.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct IntegrationOptions {
    /// Autorun value name, independent of the display name.
    pub run_value: Option<String>,
    #[serde(default)]
    pub license_name: Option<String>,
    #[serde(default)]
    pub cli_path: bool,
    /// URL scheme names owned by the application.
    #[serde(default)]
    pub protocols: Vec<String>,
}

/// Default-LAN proxy ownership; empty lists disable cleanup.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SystemProxyOptions {
    /// Exact servers only. Wildcards do not prove ownership.
    #[serde(default)]
    pub servers: Vec<String>,
    /// Explicit opt-in ownership of remote PAC URLs.
    #[serde(default)]
    pub pac_url_prefixes: Vec<String>,
}

/// A registry pointer to custom user data. Its target is logged, never deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirPointer {
    pub key: String,
    pub value: String,
}

/// StopProcesses configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ProcessOptions {
    /// Executable file names.
    #[serde(default)]
    pub names: Vec<String>,
    /// Processes receiving the session-end handshake before forced shutdown.
    #[serde(default)]
    pub graceful: Vec<String>,
    #[serde(default)]
    pub preserve_running: Vec<String>,
    #[serde(default = "graceful_timeout")]
    pub graceful_timeout_ms: u64,
}
fn graceful_timeout() -> u64 {
    10_000
}
impl Default for ProcessOptions {
    fn default() -> Self {
        Self {
            names: vec![],
            graceful: vec![],
            preserve_running: vec![],
            graceful_timeout_ms: graceful_timeout(),
        }
    }
}

/// Optional service integration configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ServiceOptions {
    /// SCM service name, also used when the service executable is missing.
    pub name: String,
    /// Service command executable, with Known Folder placeholders.
    pub path: String,
    /// Service data directory, with Known Folder placeholders.
    pub data_dir: String,
}

/// Paths removed only when the user chooses data removal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct AppDataOptions {
    /// Directories with unresolved Known Folder placeholders.
    #[serde(default)]
    pub dirs: Vec<String>,
    pub dir_pointer: Option<DirPointer>,
}

/// One contiguous file in the decompressed stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Windows-relative path, always separated by `/`.
    pub path: String,
    /// Uncompressed length.
    pub len: u64,
    /// SHA-256 of exactly `len` content bytes.
    pub sha256: [u8; 32],
    /// Installation or auxiliary role.
    pub kind: EntryKind,
}

/// The postcard header at the beginning of the zstd stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallManifest {
    /// Reject before attempting to interpret future layouts.
    pub format_version: u16,
    /// Display name, also used for output names and uninstall registration.
    pub product_name: String,
    /// Product semantic version, including prerelease/build metadata.
    pub version: String,
    /// Application identifier and shortcut AUMID.
    pub identifier: String,
    /// Publisher and registry path manufacturer.
    pub manufacturer: String,
    /// Installed executable file name, including `.exe`.
    pub main_binary_name: String,
    /// Allowed scopes.
    pub install_mode: InstallMode,
    /// Tauri defaults this to true.
    pub allow_downgrades: bool,
    /// Runtime source.
    pub webview2: WebView2Mode,
    /// Derived from installed PE imports, with an optional raised minimum.
    pub vc_runtime: Option<crate::vc_runtime::VcRuntimeRequirement>,
    /// Runtime acquisition policy, present exactly when a requirement exists.
    pub vc_redist: Option<crate::vc_runtime::VcRedistMode>,
    /// Built-in plugin configuration.
    pub installer: InstallerOptions,
    /// Contents follow in this exact order.
    pub entries: Vec<Entry>,
    /// `uninstall.exe`, installed from the setup's own head rather than the payload.
    pub uninstaller: Option<crate::uninstaller::Uninstaller>,
}

/// Manifest validation failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("unsupported manifest version {version}"))]
    ReadVersion { version: u16 },
    #[snafu(display("unsafe Windows relative path {path:?}"))]
    ValidatePath { path: String },
    #[snafu(display("duplicate or conflicting entry path {path:?}"))]
    ValidateEntries { path: String },
    #[snafu(display("entry sizes overflow u64"))]
    SumLengths,
    #[snafu(display("invalid product/config field {field}: {value:?}"))]
    ValidateIdentity { field: &'static str, value: String },
}

/// Validate on every platform using Windows rules, including device names and ADS.
pub fn validate_relative_path(path: &str) -> Result<(), Error> {
    let valid = !path.is_empty()
        && path.split('/').all(|part| {
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            let device = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|s| {
                    matches!(
                        s,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                });
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "\\:<>\"|?*".contains(c))
                && !device
        });
    if !valid {
        return Err(Error::ValidatePath {
            path: path.to_owned(),
        });
    }
    Ok(())
}

/// Reject aliases and file/directory collisions before any extraction happens.
pub fn validate_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for path in paths {
        validate_relative_path(path)?;
        if !seen.insert(path.to_lowercase()) {
            return Err(Error::ValidateEntries {
                path: path.to_owned(),
            });
        }
    }
    for path in &seen {
        for (i, _) in path.match_indices('/') {
            if seen.contains(&path[..i]) {
                return Err(Error::ValidateEntries {
                    path: path.to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// Validate names used as registry path components, executable names and URL schemes.
pub fn validate_identity(
    product: &str,
    manufacturer: &str,
    identifier: &str,
    main: &str,
    options: &InstallerOptions,
) -> Result<(), Error> {
    for (field, value) in [
        ("product", product),
        ("manufacturer", manufacturer),
        ("identifier", identifier),
        ("main-binary", main),
    ] {
        if value.is_empty() || value.contains(['/', '\\']) || value.chars().any(char::is_control) {
            return Err(Error::ValidateIdentity {
                field,
                value: value.into(),
            });
        }
    }
    validate_relative_path(product)?;
    validate_relative_path(main)?;
    if let Some(value) = &options.integrations.run_value
        && (value.is_empty() || value.chars().any(char::is_control))
    {
        return Err(Error::ValidateIdentity {
            field: "run-value",
            value: value.clone(),
        });
    }
    if let Some(service) = &options.service
        && (service.name.is_empty()
            || service.name.contains(['/', '\\'])
            || service.name.chars().any(char::is_control))
    {
        return Err(Error::ValidateIdentity {
            field: "service.name",
            value: service.name.clone(),
        });
    }
    if let Some(pointer) = &options.app_data.dir_pointer {
        let parts: Vec<_> = pointer.key.split('\\').collect();
        if parts.len() < 2
            || !parts[0].eq_ignore_ascii_case("Software")
            || parts
                .iter()
                .any(|p| p.is_empty() || matches!(*p, "." | ".."))
            || pointer.key.contains('/')
            || pointer.key.chars().any(char::is_control)
            || pointer.value.is_empty()
            || pointer.value.chars().any(char::is_control)
        {
            return Err(Error::ValidateIdentity {
                field: "app-data.dir-pointer",
                value: pointer.key.clone(),
            });
        }
    }
    for value in &options.integrations.protocols {
        if !value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c))
        {
            return Err(Error::ValidateIdentity {
                field: "protocol",
                value: value.clone(),
            });
        }
    }
    Ok(())
}

impl InstallManifest {
    /// Validate version, paths and aggregate sizes before reading file contents.
    pub fn validate(&self) -> Result<(), Error> {
        if self.format_version != FORMAT_VERSION {
            return Err(Error::ReadVersion {
                version: self.format_version,
            });
        }
        use crate::vc_runtime::VcRedistMode;
        let redists = self
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::VcRedist)
            .count();
        if self.vc_runtime.is_some() != self.vc_redist.is_some()
            || self.vc_runtime.is_some_and(|r| r.minimum.0[0] != 14)
            || redists != usize::from(self.vc_redist == Some(VcRedistMode::Embed))
        {
            return Err(Error::ValidateIdentity {
                field: "vc-runtime",
                value: "inconsistent requirement/source/auxiliary entry".into(),
            });
        }
        validate_identity(
            &self.product_name,
            &self.manufacturer,
            &self.identifier,
            &self.main_binary_name,
            &self.installer,
        )?;
        validate_paths(
            self.entries
                .iter()
                .map(|e| e.path.as_str())
                .chain(self.uninstaller.map(|_| crate::uninstaller::PATH)),
        )?;
        self.total_len()?;
        Ok(())
    }

    /// Total uncompressed content bytes, including auxiliary entries.
    pub fn total_len(&self) -> Result<u64, Error> {
        self.entries.iter().try_fold(0u64, |sum, entry| {
            sum.checked_add(entry.len).ok_or(Error::SumLengths)
        })
    }
}
