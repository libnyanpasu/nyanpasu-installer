//! Registry and shortcut operations with snapshots for pre-commit recovery.

use std::{io, path::PathBuf};

use snafu::Snafu;
use strum::{EnumIter, IntoEnumIterator};

use crate::{
    detect::{Hive, Key, Registry, Value, product_key, uninstall_key},
    engine::Plan,
    model::Scope,
};

/// Shell locations owned by this installer, resolved by a platform adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, EnumIter)]
pub enum ShortcutLocation {
    StartMenu,
    Desktop,
}

/// Shell link information, including AppUserModelID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub target: PathBuf,
    pub arguments: String,
    pub app_user_model_id: String,
}

/// Link operations are atomic on failure. Deletion must unpin the verified link
/// (or log the adapter's explicitly unsupported unpin behavior).
pub trait Shell: Send {
    fn read_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
    ) -> io::Result<Option<Shortcut>>;
    fn write_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
        shortcut: Option<&Shortcut>,
    ) -> io::Result<()>;
}

/// Integration failures retain their key or shortcut location.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Registry operation at {hive:?}\\{path} failed"))]
    Registry {
        hive: Hive,
        path: String,
        source: io::Error,
    },
    #[snafu(display("Shortcut operation at {location:?} for {name} failed"))]
    Shortcut {
        location: ShortcutLocation,
        name: String,
        source: io::Error,
    },
}

enum Undo {
    Registry {
        hive: Hive,
        path: String,
        key: Option<Key>,
    },
    Shortcut {
        scope: Scope,
        location: ShortcutLocation,
        name: String,
        link: Option<Shortcut>,
    },
}

/// Registry/link journal. Successfully committed callers simply drop it.
#[derive(Default)]
pub struct Journal {
    undo: Vec<Undo>,
}

impl Journal {
    fn registry(
        &mut self,
        registry: &mut dyn Registry,
        hive: Hive,
        path: String,
        key: Option<Key>,
    ) -> Result<(), Error> {
        let old = registry
            .read_key(hive, &path)
            .map_err(|source| Error::Registry {
                hive,
                path: path.clone(),
                source,
            })?;
        registry
            .write_key(hive, &path, key.as_ref())
            .map_err(|source| Error::Registry {
                hive,
                path: path.clone(),
                source,
            })?;
        self.undo.push(Undo::Registry {
            hive,
            path,
            key: old,
        });
        Ok(())
    }
    fn shortcut(
        &mut self,
        shell: &mut dyn Shell,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
        old: Option<Shortcut>,
        new: Option<&Shortcut>,
    ) -> Result<(), Error> {
        shell
            .write_shortcut(scope, location, name, new)
            .map_err(|source| Error::Shortcut {
                location,
                name: name.into(),
                source,
            })?;
        self.undo.push(Undo::Shortcut {
            scope,
            location,
            name: name.into(),
            link: old,
        });
        Ok(())
    }

    /// Write NSIS-compatible add/remove-program information and preferences.
    pub fn register(&mut self, registry: &mut dyn Registry, plan: &Plan) -> Result<(), Error> {
        let product = &plan.manifest.product;
        let hive = plan.choices.scope.into();
        let dir = plan.choices.directory.to_string_lossy();
        let executable = plan.choices.directory.join(&product.main_binary);
        let uninstall = format!(
            "\"{}\"",
            plan.choices.directory.join("uninstall.exe").display()
        );
        let mut key = Key::new();
        for (name, value) in [
            ("DisplayName", product.name.clone()),
            ("DisplayIcon", format!("\"{}\"", executable.display())),
            ("DisplayVersion", product.version.to_string()),
            ("Publisher", product.manufacturer.clone()),
            ("InstallLocation", format!("\"{dir}\"")),
            ("UninstallString", uninstall.clone()),
            ("QuietUninstallString", format!("{uninstall} /S")),
            ("MainBinaryName", product.main_binary.clone()),
        ] {
            key.insert(name.into(), Value::String(value));
        }
        // NSIS interpolates $MultiUser.InstallMode as the VALUE NAME.
        key.insert(
            match plan.choices.scope {
                Scope::CurrentUser => "CurrentUser",
                Scope::AllUsers => "AllUsers",
            }
            .into(),
            Value::String("1".into()),
        );
        key.insert("NoModify".into(), Value::Dword(1));
        key.insert("NoRepair".into(), Value::Dword(1));
        let bytes = plan
            .manifest
            .files
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.len));
        key.insert(
            "EstimatedSize".into(),
            Value::Dword(bytes.div_ceil(1024).min(u32::MAX as u64) as u32),
        );
        self.registry(registry, hive, uninstall_key(product), Some(key))?;
        let path = product_key(product);
        let mut prefs = registry
            .read_key(hive, &path)
            .map_err(|source| Error::Registry {
                hive,
                path: path.clone(),
                source,
            })?
            .unwrap_or_default();
        prefs.insert("".into(), Value::String(dir.into()));
        self.registry(registry, hive, path.clone(), Some(prefs))?;
        let mut language = registry
            .read_key(Hive::CurrentUser, &path)
            .map_err(|source| Error::Registry {
                hive: Hive::CurrentUser,
                path: path.clone(),
                source,
            })?
            .unwrap_or_default();
        let id = language_id(&plan.choices.language);
        language.insert("Installer Language".into(), Value::String(id.to_string()));
        self.registry(registry, Hive::CurrentUser, path, Some(language))
    }

    /// Retarget existing owned shortcuts even during updates; create only when allowed.
    pub fn shortcuts(&mut self, shell: &mut dyn Shell, plan: &Plan) -> Result<(), Error> {
        let product = &plan.manifest.product;
        let target = plan.choices.directory.join(&product.main_binary);
        let old_target = plan
            .existing
            .as_ref()
            .map(|e| e.directory.join(&e.main_binary))
            .unwrap_or_else(|| target.clone());
        for location in ShortcutLocation::iter() {
            let old = shell
                .read_shortcut(plan.choices.scope, location, &product.name)
                .map_err(|source| Error::Shortcut {
                    location,
                    name: product.name.clone(),
                    source,
                })?;
            let owned = old.as_ref().is_some_and(|s| {
                same_target(&s.target, &old_target) || same_target(&s.target, &target)
            });
            let create = !plan.args.no_shortcuts
                && !plan.update
                && (location == ShortcutLocation::StartMenu || plan.choices.desktop_shortcut);
            if owned || (old.is_none() && create) {
                let new = Shortcut {
                    target: target.clone(),
                    arguments: old
                        .as_ref()
                        .map(|s| s.arguments.clone())
                        .unwrap_or_default(),
                    app_user_model_id: product.identifier.clone(),
                };
                self.shortcut(
                    shell,
                    plan.choices.scope,
                    location,
                    &product.name,
                    old,
                    Some(&new),
                )?;
            }
        }
        Ok(())
    }

    /// Remove only links whose target belongs to this installation. Update-uninstall
    /// preserves links so the following installation can retarget them.
    pub fn unregister(
        &mut self,
        registry: &mut dyn Registry,
        shell: &mut dyn Shell,
        plan: &Plan,
    ) -> Result<(), Error> {
        self.registry(
            registry,
            plan.choices.scope.into(),
            uninstall_key(&plan.manifest.product),
            None,
        )?;
        if plan.update {
            return Ok(());
        }
        let binary = plan
            .existing
            .as_ref()
            .map(|e| &e.main_binary)
            .unwrap_or(&plan.manifest.product.main_binary);
        let target = plan.choices.directory.join(binary);
        for location in ShortcutLocation::iter() {
            let old = shell
                .read_shortcut(plan.choices.scope, location, &plan.manifest.product.name)
                .map_err(|source| Error::Shortcut {
                    location,
                    name: plan.manifest.product.name.clone(),
                    source,
                })?;
            if old
                .as_ref()
                .is_some_and(|link| same_target(&link.target, &target))
            {
                self.shortcut(
                    shell,
                    plan.choices.scope,
                    location,
                    &plan.manifest.product.name,
                    old,
                    None,
                )?;
            }
        }
        Ok(())
    }

    /// Restore all successful writes in reverse order, attempting every recovery step.
    pub fn rollback(self, registry: &mut dyn Registry, shell: &mut dyn Shell) -> Vec<Error> {
        let mut failures = Vec::new();
        for undo in self.undo.into_iter().rev() {
            let result = match undo {
                Undo::Registry { hive, path, key } => registry
                    .write_key(hive, &path, key.as_ref())
                    .map_err(|source| Error::Registry { hive, path, source }),
                Undo::Shortcut {
                    scope,
                    location,
                    name,
                    link,
                } => shell
                    .write_shortcut(scope, location, &name, link.as_ref())
                    .map_err(|source| Error::Shortcut {
                        location,
                        name,
                        source,
                    }),
            };
            if let Err(error) = result {
                failures.push(error);
            }
        }
        failures
    }
}

fn same_target(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy()
        .replace('\\', "/")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/"))
}

#[derive(strum::EnumString)]
#[repr(u16)]
enum Language {
    #[strum(serialize = "en", serialize = "en_US", serialize = "1033")]
    English = 1033,
    #[strum(serialize = "ja", serialize = "1041")]
    Japanese = 1041,
    #[strum(serialize = "ko", serialize = "1042")]
    Korean = 1042,
    #[strum(serialize = "ru", serialize = "1049")]
    Russian = 1049,
    #[strum(serialize = "zh_CN", serialize = "zh-Hans", serialize = "2052")]
    SimplifiedChinese = 2052,
    #[strum(serialize = "zh_TW", serialize = "zh-Hant", serialize = "1028")]
    TraditionalChinese = 1028,
}

/// NSIS language ID; unknown strings deliberately fall back to English.
pub fn language_id(language: &str) -> u16 {
    language.parse::<Language>().unwrap_or(Language::English) as u16
}
