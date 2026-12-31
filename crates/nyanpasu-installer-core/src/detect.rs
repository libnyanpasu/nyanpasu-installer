//! Existing-install detection and semantic version precedence.

use std::{cmp::Ordering, collections::BTreeMap, io, path::PathBuf};

use semver::Version;
use snafu::Snafu;
use strum::EnumIter;

use crate::{
    model::{ExistingInstall, InstallKind, Product, Scope},
    transaction::{Fs, RECORD_NAME},
};

/// Explicit registry views. Normal installer keys use the native 64-bit view.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    EnumIter,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
    LocalMachine32,
    ClassesRoot,
}

impl From<Scope> for Hive {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::CurrentUser => Self::CurrentUser,
            Scope::AllUsers => Self::LocalMachine,
        }
    }
}

/// Registry values needed by the portable engine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Value {
    String(String),
    Dword(u32),
    /// Preserve unrelated registry types when restoring a preference key.
    Raw {
        kind: u32,
        bytes: Vec<u8>,
    },
}

/// A complete value snapshot of a key. Installer-owned keys have no subkeys.
pub type Key = BTreeMap<String, Value>;

pub fn field<'a>(key: &'a Key, name: &str) -> Option<&'a Value> {
    key.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}
pub struct Change<'a> {
    pub hive: Hive,
    pub path: &'a str,
    pub name: &'a str,
    pub expected: Option<&'a Value>,
    pub new: Option<&'a Value>,
    pub intent: Option<(&'a str, &'a Value)>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Mutation {
    Unchanged,
    Written,
    Conflict,
}
impl Change<'_> {
    pub fn compare(&self, key: &Key) -> Option<Mutation> {
        let now = field(key, self.name);
        if now == self.new {
            Some(Mutation::Unchanged)
        } else if now != self.expected {
            Some(Mutation::Conflict)
        } else {
            None
        }
    }
}
/// Reads/writes one key atomically; `None` deletes that key. Adapters must not
/// delete siblings. Protocol trees are removed through `remove_tree` explicitly.
pub trait ProductGuard {}
impl ProductGuard for () {}
pub trait Registry: Send {
    fn product_guard(&self, _id: &str) -> io::Result<Box<dyn ProductGuard>> {
        Ok(Box::new(()))
    }
    fn subkeys(&mut self, _hive: Hive, _path: &str) -> io::Result<Vec<String>> {
        Ok(vec![])
    }
    fn account(&self) -> io::Result<String> {
        Ok(String::new())
    }
    fn interactive_key(&mut self, path: &str) -> io::Result<Option<Key>> {
        self.read_key(Hive::CurrentUser, path)
    }
    fn interactive_account(&self) -> io::Result<String> {
        self.account()
    }
    /// In-memory adapters serialize through &mut self. Windows commits both keys in one KTM transaction.
    fn compare_write(&mut self, change: Change<'_>) -> io::Result<Mutation> {
        let key = self.read_key(change.hive, change.path)?.unwrap_or_default();
        if let Some(outcome) = change.compare(&key) {
            return Ok(outcome);
        }
        let name = key
            .keys()
            .find(|n| n.eq_ignore_ascii_case(change.name))
            .map_or(change.name, String::as_str);
        if let Some((path, value)) = change.intent {
            self.set_value(change.hive, path, "Undo", value)?;
        }
        if let Some(value) = change.new {
            self.set_value(change.hive, change.path, name, value)?;
        } else {
            self.remove_value(change.hive, change.path, name)?;
        }
        Ok(Mutation::Written)
    }
    fn notify_environment(&mut self) {}
    fn set_value(&mut self, hive: Hive, path: &str, name: &str, value: &Value) -> io::Result<()> {
        let mut key = self.read_key(hive, path)?.unwrap_or_default();
        key.insert(name.into(), value.clone());
        self.write_key(hive, path, Some(&key))
    }
    fn read_key(&mut self, hive: Hive, path: &str) -> io::Result<Option<Key>>;
    fn write_key(&mut self, hive: Hive, path: &str, key: Option<&Key>) -> io::Result<()>;
    fn remove_value(&mut self, hive: Hive, path: &str, name: &str) -> io::Result<()>;
    fn remove_tree(&mut self, hive: Hive, path: &str) -> io::Result<()>;
}

/// Registry detection failures preserve the relevant key/value or file path.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Cannot recover installation at {}", path.display()))]
    Recover {
        path: PathBuf,
        source: crate::transaction::Error,
    },
    #[snafu(display("Cannot read {hive:?}\\{path}"))]
    ReadRegistry {
        hive: Hive,
        path: String,
        source: io::Error,
    },
    #[snafu(display("Missing {name} in {path}"))]
    MissingValue { path: String, name: &'static str },
    #[snafu(display("Invalid installed version {value}"))]
    ParseVersion {
        value: String,
        source: semver::Error,
    },
    #[snafu(display("Cannot read installation record at {}", path.display()))]
    ReadRecord { path: PathBuf, source: io::Error },
    #[snafu(display("Unrecognized uninstaller {value}"))]
    Uninstaller { value: String },
}

/// NSIS uses the product name, not the application identifier, as the key name.
pub fn uninstall_key(product: &Product) -> String {
    format!(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}",
        product.name
    )
}

/// Directory/language preference key, retained on ordinary uninstall.
pub fn product_key(product: &Product) -> String {
    format!(r"Software\{}\{}", product.manufacturer, product.name)
}

pub fn string(key: &Key, name: &str) -> Option<String> {
    match field(key, name) {
        Some(Value::String(v)) if !v.is_empty() => Some(v.clone()),
        _ => None,
    }
}

/// WiX writes GUID keys instead of the NSIS product key.
pub fn reject_msi(registry: &mut dyn Registry, product: &Product) -> io::Result<()> {
    const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    use strum::IntoEnumIterator;
    for hive in Hive::iter().filter(|h| *h != Hive::ClassesRoot) {
        for id in registry.subkeys(hive, ROOT)? {
            if id.len() != 38
                || !id.starts_with('{')
                || !id.ends_with('}')
                || !id[1..37].bytes().enumerate().all(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        c == b'-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                })
            {
                continue;
            }
            // A third-party installer can own an inaccessible or malformed key.
            let Ok(Some(key)) = registry.read_key(hive, &format!(r"{ROOT}\{id}")) else {
                continue;
            };
            if string(&key, "DisplayName").is_some_and(|v| v.eq_ignore_ascii_case(&product.name))
                && string(&key, "Publisher")
                    .is_some_and(|v| v.eq_ignore_ascii_case(&product.manufacturer))
                && (matches!(field(&key, "WindowsInstaller"), Some(Value::Dword(1)))
                    || string(&key, "UninstallString")
                        .is_some_and(|cmd| cmd.to_lowercase().contains("msiexec")))
            {
                return Err(io::Error::other(format!(
                    "Uninstall the existing MSI installation of {} ({id}) before running setup.",
                    product.name
                )));
            }
        }
    }
    Ok(())
}

/// Independent result per scope; a malformed hive never hides the other install.
pub fn detect(
    registry: &mut dyn Registry,
    fs: &mut dyn Fs,
    product: &Product,
    events: &mut dyn crate::events::Events,
) -> Vec<(Scope, Result<Option<ExistingInstall>, Error>)> {
    use strum::IntoEnumIterator;
    Scope::iter()
        .map(|scope| (scope, detect_scope(registry, fs, product, scope, events)))
        .collect()
}

pub fn detect_scope(
    registry: &mut dyn Registry,
    fs: &mut dyn Fs,
    product: &Product,
    scope: Scope,
    events: &mut dyn crate::events::Events,
) -> Result<Option<ExistingInstall>, Error> {
    let hive = scope.into();
    let path = uninstall_key(product);
    let Some(key) = registry
        .read_key(hive, &path)
        .map_err(|source| Error::ReadRegistry {
            hive,
            path: path.clone(),
            source,
        })?
    else {
        return Ok(None);
    };
    let pref_path = product_key(product);
    let pref = registry
        .read_key(hive, &pref_path)
        .map_err(|source| Error::ReadRegistry {
            hive,
            path: pref_path,
            source,
        })?;
    let required = |name| {
        string(&key, name).ok_or_else(|| Error::MissingValue {
            path: path.clone(),
            name,
        })
    };
    let directory = pref
        .as_ref()
        .and_then(|k| string(k, ""))
        .or_else(|| string(&key, "InstallLocation"))
        .ok_or_else(|| Error::MissingValue {
            path: path.clone(),
            name: "InstallLocation",
        })?;
    let directory = PathBuf::from(directory.trim_matches('"'));
    let version_text = required("DisplayVersion")?;
    let version = Version::parse(&version_text).map_err(|source| Error::ParseVersion {
        value: version_text,
        source,
    })?;
    let mut main_binary =
        string(&key, "MainBinaryName").unwrap_or_else(|| product.main_binary.clone());
    if product.identifier == "moe.elaina.clash.nyanpasu"
        && !fs
            .exists(&directory.join(&main_binary))
            .map_err(|source| Error::ReadRecord {
                path: directory.clone(),
                source,
            })?
        && fs
            .exists(&directory.join("clash-nyanpasu.exe"))
            .map_err(|source| Error::ReadRecord {
                path: directory.clone(),
                source,
            })?
    {
        main_binary = "clash-nyanpasu.exe".into();
    }
    let record_path = directory.join(RECORD_NAME);
    let bytes = fs
        .read_file(&record_path)
        .map_err(|source| Error::ReadRecord {
            path: record_path.clone(),
            source,
        })?;
    let kind = if let Some(bytes) = bytes {
        let decoded = nyanpasu_installer_format::InstallRecord::from_json(&bytes);
        if matches!(
            &decoded,
            Err(nyanpasu_installer_format::record::Error::ReadVersion { .. }
                | nyanpasu_installer_format::record::Error::Inventory)
        ) {
            return Err(Error::ReadRecord {
                path: record_path,
                source: io::Error::other(decoded.unwrap_err()),
            });
        }
        let record = decoded.map_err(io::Error::other).and_then(|record| {
            crate::model::UninstallSpec::try_from(record).map_err(io::Error::other)
        });
        match record {
            Ok(spec) => {
                if spec.product.name != product.name
                    || spec.product.identifier != product.identifier
                    || spec.product.manufacturer != product.manufacturer
                    || spec.scope != scope
                    || !spec.record.matches_directory(&directory)
                {
                    return Err(Error::ReadRecord {
                        path: record_path,
                        source: io::Error::other(
                            "record identity does not match detected product/scope",
                        ),
                    });
                }
                InstallKind::Recorded(Box::new(spec.record))
            }
            Err(error) => {
                events.emit(crate::events::Event::Warning {
                    phase: crate::engine::Phase::Init,
                    plugin: "InstallRecord",
                    technical: format!("{}: {error}", record_path.display()),
                });
                InstallKind::known_files(&bytes)
            }
        }
    } else {
        let command = required("UninstallString")?;
        let executable = if let Some(rest) = command.strip_prefix('"') {
            rest.split('"').next().unwrap_or("")
        } else {
            command.trim()
        };
        let expected = directory
            .join("uninstall.exe")
            .to_string_lossy()
            .replace('\\', "/");
        if !executable
            .replace('\\', "/")
            .eq_ignore_ascii_case(&expected)
        {
            return Err(Error::Uninstaller { value: command });
        }
        InstallKind::Nsis
    };
    let (version, main_binary) = match &kind {
        InstallKind::Recorded(record) => (
            record
                .product_version
                .parse()
                .expect("validated record version"),
            record.main_binary_name.clone(),
        ),
        _ => (version, main_binary),
    };
    Ok(Some(ExistingInstall {
        scope,
        directory,
        version,
        main_binary,
        kind,
    }))
}

/// Maintenance relationship using SemVer precedence (build metadata is ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, EnumIter)]
pub enum VersionRelation {
    Upgrade,
    Same,
    Downgrade,
}

/// Prereleases compare according to SemVer, never lexically or as Windows versions.
pub fn compare(installed: &Version, incoming: &Version) -> VersionRelation {
    match incoming.cmp_precedence(installed) {
        Ordering::Less => VersionRelation::Downgrade,
        Ordering::Equal => VersionRelation::Same,
        Ordering::Greater => VersionRelation::Upgrade,
    }
}

/// Never guess between scopes. A supplied directory must also match when only
/// one hive exists, so stale updater invocations cannot replace another copy.
pub fn select_instance(
    fs: &mut dyn Fs,
    mut candidates: Vec<ExistingInstall>,
    update: bool,
    directory: Option<&std::path::Path>,
) -> io::Result<Option<ExistingInstall>> {
    if let Some(dir) = directory {
        let mut matches = vec![];
        for candidate in candidates {
            if fs.same_directory(&candidate.directory, dir)? {
                matches.push(candidate)
            }
        }
        if matches.is_empty() && !update {
            return Err(io::Error::other("existing installation directory differs"));
        }
        candidates = matches;
    }
    if candidates.len() > 1 {
        return Err(io::Error::other(
            "multiple installations; specify the exact installation directory or scope",
        ));
    }
    if update && candidates.is_empty() {
        return Err(io::Error::other("no matching installation for /UPDATE"));
    }
    Ok(candidates.pop())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semver_precedence() {
        for (old, new, relation) in [
            ("2.0.0-rc.2", "2.0.0-rc.10", VersionRelation::Upgrade),
            ("2.0.0-alpha+abc", "2.0.0-alpha+xyz", VersionRelation::Same),
            ("2.0.0", "2.0.0-rc.2", VersionRelation::Downgrade),
            ("2.0.0-alpha+abc", "2.0.0-rc.2", VersionRelation::Upgrade),
        ] {
            assert_eq!(
                compare(&old.parse().unwrap(), &new.parse().unwrap()),
                relation
            );
        }
    }
}
