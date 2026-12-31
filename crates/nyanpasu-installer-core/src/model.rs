//! Domain inputs supplied by the payload/session adapter, independent of its wire format.

use std::path::PathBuf;

use semver::Version;
use serde::{Deserialize, Serialize};
use strum::EnumIter;

pub use nyanpasu_installer_format::{InstallRecord, manifest::ServiceOptions, record::Scope};

/// Scopes offered by the bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter)]
pub enum InstallMode {
    CurrentUser,
    AllUsers,
    Both,
}

impl InstallMode {
    /// Whether a scope can be selected for this bundle.
    pub fn allows(self, scope: Scope) -> bool {
        matches!(
            (self, scope),
            (Self::Both, _)
                | (Self::CurrentUser, Scope::CurrentUser)
                | (Self::AllUsers, Scope::AllUsers)
        )
    }
}

/// Product identity. Binary names include `.exe` throughout core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    pub name: String,
    pub manufacturer: String,
    pub identifier: String,
    pub version: Version,
    pub main_binary: String,
}

/// A file installed from the payload (auxiliary entries are excluded by the adapter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSpec {
    pub path: String,
    pub len: u64,
    pub sha256: [u8; 32],
}

/// Runtime dependency source; embedded bootstrapper remains an auxiliary payload entry.
#[derive(Clone, Debug, PartialEq, Eq, strum::EnumIter)]
pub enum WebViewMode {
    Embed,
    Download,
    Fixed,
    None,
}

/// Built-in plugin configuration, provided by the bundle/composition root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginOptions {
    pub processes: Vec<String>,
    pub preserve_running: Vec<String>,
    pub license_name: Option<String>,
    pub cli_path: bool,
    pub graceful: Vec<String>,
    pub graceful_timeout_ms: u64,
    pub system_proxy: nyanpasu_installer_format::manifest::SystemProxyOptions,
    pub dir_pointer: Option<nyanpasu_installer_format::manifest::DirPointer>,
    pub service: Option<ServiceOptions>,
    pub app_data: Vec<String>,
    /// Runtime-registered protocols to remove. Empty for products without protocols.
    pub protocols: Vec<String>,
    pub run_value: Option<String>,
    pub webview: WebViewMode,
    pub vc_runtime: Option<(
        nyanpasu_installer_format::vc_runtime::VcRuntimeRequirement,
        nyanpasu_installer_format::vc_runtime::VcRedistMode,
    )>,
}

/// The bundle's policy and installed file set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub product: Product,
    pub install_mode: InstallMode,
    pub allow_downgrades: bool,
    pub has_license: bool,
    pub files: Vec<FileSpec>,
    pub plugins: PluginOptions,
}

/// Where the previous file inventory came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallKind {
    Recorded(Box<InstallRecord>),
    Nsis,
    /// Corrupt modern record: take over known files, never invoke the bare stub as NSIS.
    KnownFiles([u8; 32]),
}

impl InstallKind {
    pub fn known_files(bytes: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        Self::KnownFiles(Sha256::digest(bytes).into())
    }
}

/// Existing installation selected by scope, never inferred from directory ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingInstall {
    pub scope: Scope,
    pub directory: PathBuf,
    pub version: Version,
    pub main_binary: String,
    pub kind: InstallKind,
}

/// Maintenance operation selected by the user.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, EnumIter)]
pub enum Maintenance {
    #[default]
    Overwrite,
    UninstallFirst,
    Uninstall,
}

/// All choices that must survive an elevated continuation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Choices {
    pub scope: Scope,
    pub directory: PathBuf,
    pub maintenance: Maintenance,
    pub options: crate::options::Options,
    pub remove_data: bool,
    pub launch_after: bool,
    pub language: String,
}

/// Bare-uninstaller input: no payload entries, hashes, or dependency source required.
#[derive(Clone, Debug)]
pub struct UninstallSpec {
    pub product: Product,
    pub installer: nyanpasu_installer_format::InstallerOptions,
    pub scope: Scope,
    pub record: InstallRecord,
}

#[derive(Debug, snafu::Snafu)]
pub enum Error {
    #[snafu(display("Invalid product version {value}"))]
    Version {
        value: String,
        source: semver::Error,
    },
    #[snafu(display("Invalid uninstall record"))]
    Record {
        source: nyanpasu_installer_format::record::Error,
    },
    #[snafu(display("Invalid payload manifest"))]
    Manifest {
        source: nyanpasu_installer_format::manifest::Error,
    },
}

impl PluginOptions {
    pub fn from_options(
        options: &nyanpasu_installer_format::InstallerOptions,
        webview: WebViewMode,
    ) -> Self {
        Self {
            processes: options.processes.names.clone(),
            preserve_running: options.processes.preserve_running.clone(),
            license_name: options.integrations.license_name.clone(),
            cli_path: options.integrations.cli_path,
            graceful: options.processes.graceful.clone(),
            graceful_timeout_ms: options.processes.graceful_timeout_ms,
            system_proxy: options.system_proxy.clone(),
            dir_pointer: options.app_data.dir_pointer.clone(),
            service: options.service.clone(),
            app_data: options.app_data.dirs.clone(),
            protocols: options.integrations.protocols.clone(),
            run_value: options.integrations.run_value.clone(),
            webview,
            vc_runtime: None,
        }
    }
    pub fn installer_options(&self) -> nyanpasu_installer_format::InstallerOptions {
        use nyanpasu_installer_format::manifest::*;
        InstallerOptions {
            processes: ProcessOptions {
                names: self.processes.clone(),
                preserve_running: self.preserve_running.clone(),
                graceful: self.graceful.clone(),
                graceful_timeout_ms: self.graceful_timeout_ms,
            },
            system_proxy: self.system_proxy.clone(),
            service: self.service.clone(),
            app_data: AppDataOptions {
                dirs: self.app_data.clone(),
                dir_pointer: self.dir_pointer.clone(),
            },
            integrations: IntegrationOptions {
                run_value: self.run_value.clone(),
                license_name: self.license_name.clone(),
                cli_path: self.cli_path,
                protocols: self.protocols.clone(),
            },
        }
    }
}
impl TryFrom<&nyanpasu_installer_format::InstallManifest> for Manifest {
    type Error = Error;
    fn try_from(m: &nyanpasu_installer_format::InstallManifest) -> Result<Self, Error> {
        use nyanpasu_installer_format::{EntryKind, InstallMode as WireMode, WebView2Mode};
        m.validate().map_err(|source| Error::Manifest { source })?;
        Ok(Self {
            product: Product {
                name: m.product_name.clone(),
                manufacturer: m.manufacturer.clone(),
                identifier: m.identifier.clone(),
                version: m.version.parse().map_err(|source| Error::Version {
                    value: m.version.clone(),
                    source,
                })?,
                main_binary: m.main_binary_name.clone(),
            },
            install_mode: match m.install_mode {
                WireMode::CurrentUser => InstallMode::CurrentUser,
                WireMode::PerMachine => InstallMode::AllUsers,
                WireMode::Both => InstallMode::Both,
            },
            allow_downgrades: m.allow_downgrades,
            has_license: m.entries.iter().any(|e| e.kind == EntryKind::License),
            files: m
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::InstalledFile)
                .map(|e| FileSpec {
                    path: e.path.clone(),
                    len: e.len,
                    sha256: e.sha256,
                })
                // Last, after the payload's files: the setup writes it from its own head.
                .chain(m.uninstaller.map(|u| FileSpec {
                    path: nyanpasu_installer_format::uninstaller::PATH.into(),
                    len: u.len,
                    sha256: u.sha256,
                }))
                .collect(),
            plugins: PluginOptions {
                vc_runtime: m.vc_runtime.zip(m.vc_redist),
                ..PluginOptions::from_options(
                    &m.installer,
                    match m.webview2 {
                        WebView2Mode::Embed => WebViewMode::Embed,
                        WebView2Mode::Download => WebViewMode::Download,
                        WebView2Mode::None => WebViewMode::None,
                        WebView2Mode::Fixed => WebViewMode::Fixed,
                    },
                )
            },
        })
    }
}
impl TryFrom<InstallRecord> for UninstallSpec {
    type Error = Error;
    fn try_from(record: InstallRecord) -> Result<Self, Error> {
        record
            .validate()
            .map_err(|source| Error::Record { source })?;
        Ok(Self {
            product: Product {
                name: record.product_name.clone(),
                manufacturer: record.manufacturer.clone(),
                identifier: record.identifier.clone(),
                version: record
                    .product_version
                    .parse()
                    .map_err(|source| Error::Version {
                        value: record.product_version.clone(),
                        source,
                    })?,
                main_binary: record.main_binary_name.clone(),
            },
            installer: record.installer.clone(),
            scope: record.scope,
            record,
        })
    }
}
impl UninstallSpec {
    /// Policy-only wizard input; uninstall never reads a payload.
    pub fn manifest(&self) -> Manifest {
        Manifest {
            product: self.product.clone(),
            install_mode: match self.scope {
                Scope::CurrentUser => InstallMode::CurrentUser,
                Scope::AllUsers => InstallMode::AllUsers,
            },
            allow_downgrades: true,
            has_license: false,
            files: vec![],
            plugins: PluginOptions::from_options(&self.installer, WebViewMode::Fixed),
        }
    }
    pub fn existing(&self, directory: PathBuf) -> ExistingInstall {
        ExistingInstall {
            scope: self.scope,
            directory,
            version: self.product.version.clone(),
            main_binary: self.product.main_binary.clone(),
            kind: InstallKind::Recorded(Box::new(self.record.clone())),
        }
    }
}
