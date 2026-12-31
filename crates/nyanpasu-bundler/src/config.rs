//! Deliberately small Tauri projection and ordered RFC 7386 overrides.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use nyanpasu_installer_format::{InstallMode, InstallerOptions, manifest};
use serde::Deserialize;
use serde_json::Value;
use snafu::{ResultExt, Snafu};

/// Fields consumed from the merged Tauri configuration; unknown fields are ignored.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TauriConfig {
    /// Display name and artifact name prefix.
    pub product_name: String,
    /// Semantic product version.
    pub version: String,
    /// AUMID and product identity.
    pub identifier: String,
    /// Tauri executable name without `.exe`; defaults to the product name.
    pub main_binary_name: Option<String>,
    /// Packaging fields.
    #[serde(default)]
    pub bundle: BundleConfig,
}

/// Portable subset of Tauri's bundle settings.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleConfig {
    /// Publisher, used as the registry manufacturer.
    #[serde(alias = "manufacturer")]
    pub publisher: Option<String>,
    /// Target-suffixed sidecar source paths relative to the config directory.
    pub external_bin: Option<Vec<String>>,
    /// File/directory patterns or source-to-destination mappings.
    pub resources: Option<Resources>,
    /// Wizard license, relative to the config directory.
    pub license_file: Option<PathBuf>,
    /// Icons; the first `.ico` is used for setup resources.
    pub icon: Option<Vec<PathBuf>>,
    /// Setup file description.
    pub short_description: Option<String>,
    /// Copyright string embedded in VERSIONINFO.
    pub copyright: Option<String>,
    /// Windows packaging settings.
    #[serde(default)]
    pub windows: WindowsConfig,
}

/// Tauri accepts either a list preserving layout or explicit resource mappings.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Resources {
    /// Relative paths/globs preserve their layout (including `_up_` components).
    List(Vec<String>),
    /// Directory mappings preserve layout below each source directory.
    Map(BTreeMap<String, String>),
}

/// Windows-specific options needed by the runtime and resource editor.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsConfig {
    /// Tauri's default is true.
    pub allow_downgrades: Option<bool>,
    /// NSIS-compatible scope selection and icon.
    #[serde(default)]
    pub nsis: NsisConfig,
    /// Used by `--webview2 fixed` when no explicit directory is supplied.
    pub webview_install_mode: Option<RuntimeConfig>,
}

/// Scope/icon fields from `bundle.windows.nsis`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NsisConfig {
    /// Tauri defaults to current-user installation.
    #[serde(default)]
    pub install_mode: InstallMode,
    /// Prefer this over the bundle icon list when supplied.
    pub installer_icon: Option<PathBuf>,
}

/// Only the configured fixed-runtime directory is needed at packaging time.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfig {
    /// Usually `WebView2` in the fixed variant override.
    pub path: Option<PathBuf>,
}

/// Configuration IO and validation failures.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("cannot read config {path:?}: {source}"))]
    Read { path: PathBuf, source: io::Error },
    #[snafu(display("cannot parse JSON config {path:?}: {source}"))]
    ParseJson {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[snafu(display("invalid merged Tauri config {path:?}: {source}"))]
    Decode {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[snafu(display("cannot parse installer config {path:?}: {source}"))]
    ParseInstaller {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[snafu(display("invalid product version {version}: {source}"))]
    ValidateVersion {
        version: String,
        source: semver::Error,
    },
    #[snafu(display("invalid {field} value {value:?}"))]
    ValidateValue { field: &'static str, value: String },
}

/// Apply RFC 7386 exactly: null deletes object members; other values replace.
pub fn merge_patch(target: &mut Value, patch: Value) {
    if let Value::Object(patch) = patch {
        if !target.is_object() {
            *target = Value::Object(Default::default());
        }
        let object = target.as_object_mut().unwrap();
        for (key, value) in patch {
            if value.is_null() {
                object.remove(&key);
            } else {
                merge_patch(object.entry(key).or_insert(Value::Null), value);
            }
        }
    } else {
        *target = patch;
    }
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let bytes = fs::read(path).context(ReadSnafu { path })?;
    serde_json::from_slice(&bytes).context(ParseJsonSnafu { path })
}

/// Load the base config and every `-c` override in command-line order.
pub fn load_tauri(path: &Path, overrides: &[PathBuf]) -> Result<TauriConfig, Error> {
    let mut json = read_json(path)?;
    for patch in overrides {
        merge_patch(&mut json, read_json(patch)?);
    }
    let config: TauriConfig = serde_json::from_value(json).context(DecodeSnafu { path })?;
    config.validate()?;
    Ok(config)
}

/// Strictly parse §7.2 while leaving Known Folder placeholders as literal strings.
pub fn load_installer(path: &Path) -> Result<InstallerOptions, Error> {
    let text = fs::read_to_string(path).context(ReadSnafu { path })?;
    let mut value: toml::Value = toml::from_str(&text).context(ParseInstallerSnafu { path })?;
    if let Some(table) = value.as_table_mut() {
        table.remove("package");
        table.remove("vc-runtime");
        table.remove("signing");
    }
    value.try_into().context(ParseInstallerSnafu { path })
}

impl TauriConfig {
    /// Installed main executable name, using Tauri's append-extension rule.
    pub fn main_exe(&self) -> String {
        format!(
            "{}.exe",
            self.main_binary_name
                .as_deref()
                .unwrap_or(&self.product_name)
        )
    }

    /// Tauri's publisher fallback is the second identifier component.
    pub fn manufacturer(&self) -> &str {
        self.bundle.publisher.as_deref().unwrap_or_else(|| {
            self.identifier
                .split('.')
                .nth(1)
                .unwrap_or(&self.identifier)
        })
    }

    /// Configured Windows icon or the conventional `icons/icon.ico`.
    pub fn icon(&self) -> PathBuf {
        self.bundle
            .windows
            .nsis
            .installer_icon
            .clone()
            .or_else(|| {
                self.bundle
                    .icon
                    .as_ref()?
                    .iter()
                    .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ico")))
                    .cloned()
            })
            .unwrap_or_else(|| PathBuf::from("icons/icon.ico"))
    }

    pub fn validate(&self) -> Result<(), Error> {
        PackageManifest::from(self).validate()
    }
}

/// Authoring input only. No build-machine paths are serialized into the install record.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PackageManifest {
    pub product_name: String,
    pub version: String,
    pub identifier: String,
    pub manufacturer: String,
    pub executable: String,
    pub icon: PathBuf,
    #[serde(default)]
    pub install_mode: InstallMode,
    #[serde(default)]
    pub allow_downgrades: bool,
    pub resources: Option<Resources>,
    pub license_file: Option<PathBuf>,
    pub short_description: Option<String>,
    pub copyright: Option<String>,
    pub fixed_runtime: Option<PathBuf>,
    #[serde(skip)]
    pub tauri_sidecars: Vec<String>,
}
impl From<&TauriConfig> for PackageManifest {
    fn from(t: &TauriConfig) -> Self {
        let bundle = &t.bundle;
        Self {
            product_name: t.product_name.clone(),
            version: t.version.clone(),
            identifier: t.identifier.clone(),
            manufacturer: t.manufacturer().into(),
            executable: t.main_exe(),
            icon: t.icon(),
            install_mode: bundle.windows.nsis.install_mode,
            allow_downgrades: bundle.windows.allow_downgrades.unwrap_or(true),
            resources: bundle.resources.clone(),
            license_file: bundle.license_file.clone(),
            short_description: bundle.short_description.clone(),
            copyright: bundle.copyright.clone(),
            fixed_runtime: bundle
                .windows
                .webview_install_mode
                .as_ref()
                .and_then(|v| v.path.clone()),
            tauri_sidecars: bundle.external_bin.clone().unwrap_or_default(),
        }
    }
}
pub fn load_package(path: &Path) -> Result<PackageManifest, Error> {
    #[derive(Deserialize)]
    struct Input {
        package: PackageManifest,
    }
    let text = fs::read_to_string(path).context(ReadSnafu { path })?;
    let input: Input = toml::from_str(&text).context(ParseInstallerSnafu { path })?;
    input.package.validate()?;
    Ok(input.package)
}
impl PackageManifest {
    /// Validate fields used in filenames and registry identity before any copying.
    pub fn validate(&self) -> Result<(), Error> {
        semver::Version::parse(&self.version).context(ValidateVersionSnafu {
            version: &self.version,
        })?;
        for (field, value) in [
            ("productName", self.product_name.as_str()),
            ("mainBinaryName", self.executable.as_str()),
        ] {
            if value.contains('/') || manifest::validate_relative_path(value).is_err() {
                return Err(Error::ValidateValue {
                    field,
                    value: value.to_owned(),
                });
            }
        }
        for (field, value) in [
            ("identifier", self.identifier.as_str()),
            ("manufacturer", self.manufacturer.as_str()),
        ] {
            if value.is_empty()
                || value
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            {
                return Err(Error::ValidateValue {
                    field,
                    value: value.to_owned(),
                });
            }
        }
        Ok(())
    }
}

/// `[signing]`: the installed files besides the app and the uninstaller that are
/// our own builds. Only these, the app, the uninstaller and the setup are signed;
/// everything else keeps the signature its vendor gave it, or none.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SigningOptions {
    /// Installed `/`-separated paths or glob patterns, each matching some file.
    #[serde(default)]
    pub files: Vec<String>,
}

/// Bundler-only; never stored in an uninstall record.
pub fn load_signing(path: &Path) -> Result<SigningOptions, Error> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(default)]
        signing: SigningOptions,
    }
    let text = fs::read_to_string(path).context(ReadSnafu { path })?;
    let config: Config = toml::from_str(&text).context(ParseInstallerSnafu { path })?;
    Ok(config.signing)
}

/// Bundler-only override; never stored in an uninstall record.
pub fn load_vc_runtime(path: &Path) -> Result<crate::vc_runtime::Options, Error> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(default, rename = "vc-runtime")]
        vc_runtime: crate::vc_runtime::Options,
    }
    let text = fs::read_to_string(path).context(ReadSnafu { path })?;
    let config: Config = toml::from_str(&text).context(ParseInstallerSnafu { path })?;
    Ok(config.vc_runtime)
}
