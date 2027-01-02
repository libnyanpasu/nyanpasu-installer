//! Registry and shortcut operations with snapshots for pre-commit recovery.

use std::{io, path::PathBuf};

use crate::{
    engine::{Context, Hook},
    model::{ExistingInstall, InstallKind, Manifest, Product},
    options::{self, HookOptionSpec},
    system_state::RUN,
    transaction::{Fs, TXN_PREFIX},
};
use nyanpasu_installer_format::record::Receipts;
use serde::{Deserialize, Serialize};
use snafu::Snafu;
mod cli_path;
pub(crate) use cli_path::remove_user_path;
use strum::{EnumIter, IntoEnumIterator};

use crate::{
    detect::{Change, Hive, Key, Mutation, Registry, Value, field, product_key, uninstall_key},
    engine::Plan,
    model::Scope,
};

/// Shell locations owned by this installer, resolved by a platform adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, EnumIter, Serialize, Deserialize)]
pub enum ShortcutLocation {
    StartMenu,
    Desktop,
}

/// Shell link information, including AppUserModelID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Serialize, Deserialize)]
enum UndoAction {
    Registry {
        hive: Hive,
        path: String,
        key: Option<Key>,
    },
    Value {
        hive: Hive,
        path: String,
        name: String,
        old: Option<Value>,
        new: Option<Value>,
    },
    Shortcut {
        scope: Scope,
        location: ShortcutLocation,
        name: String,
        link: Option<Shortcut>,
    },
}

#[derive(Serialize, Deserialize)]
struct Pending {
    identifier: String,
    scope: Scope,
    account: String,
    instance: PathBuf,
    transaction_id: String,
    work: PathBuf,
    undo: Vec<UndoAction>,
}
/// One external write-ahead log per product and scope. The work directory's
/// durable marker is the sole commit decision for files and integrations.
pub struct HookJournal {
    hive: Hive,
    path: String,
    pending: Pending,
    pub(crate) receipts: Receipts,
}
fn log_key(product: &Product) -> String {
    format!(
        r"Software\{}\{}.InstallerTransaction",
        product.manufacturer, product.name
    )
}
fn reg(hive: Hive, path: &str) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Registry {
        hive,
        path: path.into(),
        source,
    }
}
impl HookJournal {
    pub(crate) fn new(plan: &Plan, work: &std::path::Path) -> Self {
        let receipts = match plan.existing.as_ref().map(|e| &e.kind) {
            Some(InstallKind::Recorded(r)) => r.receipts.clone(),
            _ => Receipts::default(),
        };
        Self {
            hive: plan.choices.scope.into(),
            path: log_key(&plan.manifest.product),
            pending: Pending {
                identifier: plan.manifest.product.identifier.clone(),
                scope: plan.choices.scope,
                account: String::new(),
                instance: plan.choices.directory.clone(),
                transaction_id: work.file_name().unwrap().to_string_lossy().into_owned(),
                work: work.into(),
                undo: vec![],
            },
            receipts,
        }
    }
    fn push(&mut self, r: &mut dyn Registry, action: UndoAction) -> Result<(), Error> {
        self.pending.account = r.account().map_err(reg(self.hive, &self.path))?;
        self.pending.undo.push(action);
        let bytes = serde_json::to_vec(&self.pending)
            .map_err(io::Error::other)
            .map_err(reg(self.hive, &self.path))?;
        r.set_value(
            self.hive,
            &self.path,
            "Undo",
            &Value::Raw { kind: 3, bytes },
        )
        .map_err(reg(self.hive, &self.path))
    }
    pub(crate) fn clear(&self, r: &mut dyn Registry) -> Result<(), Error> {
        if self.pending.undo.is_empty() {
            return Ok(());
        }
        r.write_key(self.hive, &self.path, None)
            .map_err(reg(self.hive, &self.path))
    }
    pub(crate) fn registry(
        &mut self,
        r: &mut dyn Registry,
        hive: Hive,
        path: String,
        key: Option<Key>,
    ) -> Result<(), Error> {
        let old = r.read_key(hive, &path).map_err(reg(hive, &path))?;
        self.push(
            r,
            UndoAction::Registry {
                hive,
                path: path.clone(),
                key: old,
            },
        )?;
        r.write_key(hive, &path, key.as_ref())
            .map_err(reg(hive, &path))
    }
    fn value(
        &mut self,
        r: &mut dyn Registry,
        hive: Hive,
        path: &str,
        name: &str,
        old: Option<Value>,
        new: Option<Value>,
    ) -> Result<Mutation, Error> {
        if old == new {
            return Ok(Mutation::Unchanged);
        }
        self.pending.account = r.account().map_err(reg(self.hive, &self.path))?;
        self.pending.undo.push(UndoAction::Value {
            hive,
            path: path.into(),
            name: name.into(),
            old: old.clone(),
            new: new.clone(),
        });
        let intent = Value::Raw {
            kind: 3,
            bytes: serde_json::to_vec(&self.pending)
                .map_err(io::Error::other)
                .map_err(reg(hive, path))?,
        };
        let result = compare_write(
            r,
            Change {
                hive,
                path,
                name,
                expected: old.as_ref(),
                new: new.as_ref(),
                intent: Some((&self.path, &intent)),
            },
            false,
        );
        if !matches!(result, Ok(Mutation::Written)) {
            self.pending.undo.pop();
        }
        result.map_err(reg(hive, path))
    }
    fn shortcut(
        &mut self,
        r: &mut dyn Registry,
        shell: &mut dyn Shell,
        plan: &Plan,
        location: ShortcutLocation,
        old: Option<Shortcut>,
        new: Option<&Shortcut>,
    ) -> Result<(), Error> {
        let scope = plan.choices.scope;
        let name = &plan.manifest.product.name;
        self.push(
            r,
            UndoAction::Shortcut {
                scope,
                location,
                name: name.clone(),
                link: old,
            },
        )?;
        shell
            .write_shortcut(scope, location, name, new)
            .map_err(|source| Error::Shortcut {
                location,
                name: name.clone(),
                source,
            })
    }
    /// Extension preferences always participate in the current transaction.
    pub fn preference(
        &mut self,
        cx: &mut Context<'_>,
        plan: &Plan,
        name: &str,
        value: Option<Value>,
    ) -> Result<(), Error> {
        let path = product_key(&plan.manifest.product);
        let hive = plan.choices.scope.into();
        let old = cx
            .registry
            .read_key(hive, &path)
            .map_err(reg(hive, &path))?
            .and_then(|k| field(&k, name).cloned());
        self.value(cx.registry, hive, &path, name, old, value)
            .map(drop)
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
        let path = uninstall_key(product);
        let mut key = registry
            .read_key(hive, &path)
            .map_err(reg(hive, &path))?
            .unwrap_or_default();
        if let Some(on) = self.receipts.cli_in_path {
            key.retain(|n, _| !n.eq_ignore_ascii_case("CliInPath"));
            key.insert("CliInPath".into(), Value::String(u8::from(on).to_string()));
        }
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
            key.retain(|n, _| !n.eq_ignore_ascii_case(name));
            key.insert(name.into(), Value::String(value));
        }
        // NSIS interpolates $MultiUser.InstallMode as the VALUE NAME.
        key.insert(plan.choices.scope.to_string(), Value::String("1".into()));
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
        let prefs = registry
            .read_key(hive, &path)
            .map_err(reg(hive, &path))?
            .unwrap_or_default();
        for (name, value) in [
            ("", dir.into_owned()),
            (
                "Installer Language",
                language_id(&plan.choices.language).to_string(),
            ),
        ] {
            self.value(
                registry,
                hive,
                &path,
                name,
                field(&prefs, name).cloned(),
                Some(Value::String(value)),
            )?;
        }
        Ok(())
    }

    /// Retarget existing owned shortcuts even during updates; create only when allowed.
    pub fn shortcuts(
        &mut self,
        registry: &mut dyn Registry,
        shell: &mut dyn Shell,
        plan: &Plan,
    ) -> Result<(), Error> {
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
                && plan
                    .choices
                    .options
                    .get(shortcut_id(location))
                    .is_some_and(|v| v.checked && !v.preserve);
            if owned
                && !plan.update
                && !plan.args.no_shortcuts
                && plan
                    .choices
                    .options
                    .get(shortcut_id(location))
                    .is_some_and(|v| !v.preserve && !v.checked)
            {
                self.shortcut(registry, shell, plan, location, old, None)?;
            } else if owned || (old.is_none() && create) {
                let new = Shortcut {
                    target: target.clone(),
                    arguments: old
                        .as_ref()
                        .map(|s| s.arguments.clone())
                        .unwrap_or_default(),
                    app_user_model_id: product.identifier.clone(),
                };
                self.shortcut(registry, shell, plan, location, old, Some(&new))?;
            }
        }
        Ok(())
    }

    pub(crate) fn remove_arp(&mut self, r: &mut dyn Registry, plan: &Plan) -> Result<(), Error> {
        self.registry(
            r,
            plan.choices.scope.into(),
            uninstall_key(&plan.manifest.product),
            None,
        )
    }
    /// Remove only links whose target belongs to this installation. Update-uninstall
    /// preserves links so the following installation can retarget them.
    pub fn unregister(&mut self, cx: &mut Context<'_>, plan: &Plan) -> Result<(), Error> {
        if !plan.update {
            cli_path::CliPathHook.apply(plan, cx, self)?;
        }
        let shell = &mut *cx.shell;
        let registry = &mut *cx.registry;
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
                self.shortcut(registry, shell, plan, location, old, None)?;
            }
        }
        Ok(())
    }

    pub(crate) fn rollback(&self, r: &mut dyn Registry, shell: &mut dyn Shell) -> Vec<Error> {
        let mut failures = vec![];
        for action in self.pending.undo.iter().rev() {
            let result = match action {
                UndoAction::Registry { hive, path, key } => r
                    .write_key(*hive, path, key.as_ref())
                    .map_err(reg(*hive, path)),
                UndoAction::Value {
                    hive,
                    path,
                    name,
                    old,
                    new,
                } => compare_write(
                    r,
                    Change {
                        hive: *hive,
                        path,
                        name,
                        expected: new.as_ref(),
                        new: old.as_ref(),
                        intent: None,
                    },
                    true,
                )
                .map(|_| ())
                .map_err(reg(*hive, path)),
                UndoAction::Shortcut {
                    scope,
                    location,
                    name,
                    link,
                } => shell
                    .write_shortcut(*scope, *location, name, link.as_ref())
                    .map_err(|source| Error::Shortcut {
                        location: *location,
                        name: name.clone(),
                        source,
                    }),
            };
            if let Err(e) = result {
                failures.push(e);
            }
        }
        if failures.is_empty()
            && let Err(e) = self.clear(r)
        {
            failures.push(e)
        }
        failures
    }
}
fn compare_write(r: &mut dyn Registry, c: Change<'_>, rollback: bool) -> io::Result<Mutation> {
    let env = c.name.eq_ignore_ascii_case("Path");
    let result = r.compare_write(c)?;
    if result == Mutation::Conflict && !rollback {
        return Err(io::Error::other("registry value changed concurrently"));
    }
    if result == Mutation::Written && env {
        r.notify_environment()
    }
    Ok(result)
}
pub fn pending_directory(
    product: &Product,
    scope: Scope,
    r: &mut dyn Registry,
) -> io::Result<Option<PathBuf>> {
    let key = r
        .read_key(scope.into(), &log_key(product))?
        .unwrap_or_default();
    match field(&key, "Undo") {
        Some(Value::Raw { kind: 3, bytes }) => Ok(Some(
            serde_json::from_slice::<Pending>(bytes)
                .map_err(io::Error::other)?
                .instance,
        )),
        None => Ok(None),
        _ => Err(io::Error::other("invalid pending transaction")),
    }
}
pub fn recover_selected(
    product: &Product,
    scope: Scope,
    directory: &std::path::Path,
    r: &mut dyn Registry,
    shell: &mut dyn Shell,
    fs: &mut dyn Fs,
    events: &mut dyn crate::events::Events,
) -> io::Result<()> {
    let _guard = r.product_guard(&product.identifier)?;
    if let Some(pending) = pending_directory(product, scope, r)?
        && !fs.same_directory(&pending, directory)?
    {
        return Err(io::Error::other(
            "pending transaction belongs to another instance",
        ));
    }
    for other in Scope::iter().filter(|s| *s != scope) {
        if let Ok(Some(pending)) = pending_directory(product, other, r)
            && fs.same_directory(&pending, directory)?
        {
            return Err(io::Error::other(
                "directory belongs to a pending transaction in another scope",
            ));
        }
    }
    recover_pending(product, scope, r, shell, fs, events)?;
    crate::transaction::recover_stale(fs, directory, events).map_err(io::Error::other)
}
pub fn recover_pending(
    product: &Product,
    scope: Scope,
    r: &mut dyn Registry,
    shell: &mut dyn Shell,
    fs: &mut dyn Fs,
    events: &mut dyn crate::events::Events,
) -> io::Result<()> {
    let hive = scope.into();
    let path = log_key(product);
    let _guard = r.product_guard(&product.identifier)?;
    let Some(Value::Raw { kind: 3, bytes }) = r
        .read_key(hive, &path)?
        .and_then(|k| field(&k, "Undo").cloned())
    else {
        return Ok(());
    };
    let pending: Pending = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let root = pending
        .work
        .parent()
        .ok_or_else(|| io::Error::other("missing transaction directory"))?
        .to_owned();
    let work = pending
        .work
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.starts_with(TXN_PREFIX))
        .ok_or_else(|| io::Error::other("invalid transaction"))?;
    if pending.identifier != product.identifier
        || pending.scope != scope
        || pending.account != r.account()?
        || pending.instance != root
        || work != pending.transaction_id
    {
        return Err(io::Error::other("journal owner or instance mismatch"));
    }
    fs.validate_path(&root, work)?;
    fs.lock_install(&root)?;
    if !crate::transaction::matches_transaction(fs, &pending.work, work)?
        || r.read_key(hive, &path)?
            .as_ref()
            .and_then(|k| field(k, "Undo"))
            != Some(&Value::Raw { kind: 3, bytes })
    {
        return Err(io::Error::other(
            "integration and file transaction IDs differ",
        ));
    }
    if !fs.exists(&pending.work.join("committed"))? {
        if !fs.exists(&pending.work.join("journal.json"))?
            || pending.undo.iter().any(|a| match a {
                UndoAction::Registry { hive: h, path, .. } => {
                    !(*h == hive && *path == uninstall_key(product))
                }
                UndoAction::Value {
                    hive: h,
                    path,
                    name,
                    ..
                } => {
                    *h != hive
                        || !(path == RUN
                            || path == crate::system_state::APPROVED
                            || path == &product_key(product)
                            || (path == cli_path::key(hive) && name.eq_ignore_ascii_case("Path")))
                }
                UndoAction::Shortcut { scope: s, name, .. } => *s != scope || *name != product.name,
            })
        {
            return Err(io::Error::other("invalid integration recovery journal"));
        }
        let log = HookJournal {
            hive,
            path,
            pending,
            receipts: Default::default(),
        };
        if let Some(e) = log.rollback(r, shell).into_iter().next() {
            return Err(io::Error::other(e));
        }
    } else {
        r.write_key(hive, &path, None)?
    }
    crate::transaction::recover_stale(fs, &root, events).map_err(io::Error::other)
}
fn shortcut_id(location: ShortcutLocation) -> &'static str {
    if location == ShortcutLocation::Desktop {
        options::DESKTOP
    } else {
        options::START
    }
}
pub(crate) fn hooks() -> Vec<Box<dyn Hook>> {
    vec![
        Box::new(cli_path::CliPathHook),
        Box::new(ShortcutHook),
        Box::new(AutostartHook),
        Box::new(ArpRegistryHook),
    ]
}
struct ArpRegistryHook;
impl Hook for ArpRegistryHook {
    fn name(&self) -> &'static str {
        "ArpRegistry"
    }
    fn apply(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        journal: &mut HookJournal,
    ) -> Result<(), Error> {
        crate::engine::progress(cx.events, crate::StepKind::Register);
        journal.register(cx.registry, plan)
    }
}
struct ShortcutHook;
impl Hook for ShortcutHook {
    fn name(&self) -> &'static str {
        "Shortcuts"
    }
    fn options(&self) -> &'static [HookOptionSpec] {
        &[
            HookOptionSpec {
                id: options::DESKTOP,
                enable: "/DESKTOP_SHORTCUT",
                disable: "/NO_DESKTOP_SHORTCUT",
                interactive: true,
                unattended: true,
                shortcut: true,
            },
            HookOptionSpec {
                id: options::START,
                enable: "/START_MENU_SHORTCUT",
                disable: "/NO_START_MENU_SHORTCUT",
                interactive: true,
                unattended: true,
                shortcut: true,
            },
        ]
    }
    fn probe_defaults(
        &self,
        old: &ExistingInstall,
        m: &Manifest,
        probe: &mut crate::engine::Probe<'_>,
        options: &mut options::Options,
    ) -> io::Result<()> {
        for loc in ShortcutLocation::iter() {
            if let Some(v) = options.get_mut(shortcut_id(loc))
                && v.preserve
            {
                v.checked = probe
                    .shell
                    .read_shortcut(old.scope, loc, &m.product.name)?
                    .is_some_and(|s| same_target(&s.target, &old.directory.join(&old.main_binary)));
            }
        }
        Ok(())
    }
    fn apply(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        journal: &mut HookJournal,
    ) -> Result<(), Error> {
        crate::engine::progress(cx.events, crate::StepKind::Shortcuts);
        journal.shortcuts(cx.registry, cx.shell, plan)
    }
}
struct AutostartHook;
impl Hook for AutostartHook {
    fn name(&self) -> &'static str {
        "Autostart"
    }
    fn options(&self) -> &'static [HookOptionSpec] {
        &[HookOptionSpec {
            id: options::AUTO,
            enable: "/AUTOSTART",
            disable: "/NO_AUTOSTART",
            interactive: false,
            unattended: false,
            shortcut: false,
        }]
    }
    fn probe_defaults(
        &self,
        old: &ExistingInstall,
        m: &Manifest,
        probe: &mut crate::engine::Probe<'_>,
        options: &mut options::Options,
    ) -> io::Result<()> {
        if let Some(v) = options.get_mut(options::AUTO)
            && v.preserve
            && let Some(name) = &m.plugins.run_value
        {
            v.checked = probe
                .registry
                .read_key(old.scope.into(), RUN)?
                .and_then(|k| crate::detect::string(&k, name))
                .is_some_and(|s| run_owned(&s, &old.directory.join(&old.main_binary)));
        }
        Ok(())
    }
    fn apply(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        journal: &mut HookJournal,
    ) -> Result<(), Error> {
        let Some(name) = &plan.manifest.plugins.run_value else {
            return Ok(());
        };
        let Some(state) = plan.choices.options.get(options::AUTO) else {
            return Ok(());
        };
        let hive = plan.choices.scope.into();
        let old = cx
            .registry
            .read_key(hive, RUN)
            .map_err(reg(hive, RUN))?
            .and_then(|k| field(&k, name).cloned());
        let target = plan
            .choices
            .directory
            .join(&plan.manifest.product.main_binary);
        let previous = plan.installed_image();
        let args = match &old {
            Some(Value::String(text)) => match command_parts(text) {
                Some((exe, args)) if same_target(exe, &previous) || same_target(exe, &target) => {
                    if (state.preserve || state.checked) && same_target(exe, &target) {
                        return Ok(());
                    }
                    args
                }
                _ => return Ok(()),
            },
            None if !state.preserve && state.checked => "",
            _ => return Ok(()),
        };
        let enable = state.preserve || state.checked;
        let new = enable.then(|| Value::String(format!("\"{}\"{args}", target.display())));
        if journal.value(cx.registry, hive, RUN, name, old, new)? == Mutation::Written {
            journal.receipts.autostart_owned = enable;
            if !enable {
                let path = crate::system_state::APPROVED;
                let value = cx
                    .registry
                    .read_key(hive, path)
                    .map_err(reg(hive, path))?
                    .and_then(|k| field(&k, name).cloned());
                journal.value(cx.registry, hive, path, name, value, None)?;
            }
        }
        Ok(())
    }
}
/// Preserve the exact argument suffix, including whitespace. SCM can store
/// unquoted paths containing spaces. Accept only a complete .exe boundary.
pub(crate) fn command_parts(command: &str) -> Option<(&std::path::Path, &str)> {
    let text = command.trim_start();
    let (exe, args) = if let Some(quoted) = text.strip_prefix('"') {
        quoted.split_once('"')?
    } else {
        let end = text
            .as_bytes()
            .windows(4)
            .enumerate()
            .find(|(i, b)| {
                b.eq_ignore_ascii_case(b".exe")
                    && text
                        .as_bytes()
                        .get(i + 4)
                        .is_none_or(u8::is_ascii_whitespace)
            })?
            .0
            + 4;
        text.split_at(end)
    };
    (!exe.contains('"') && (args.is_empty() || args.starts_with(char::is_whitespace)))
        .then_some((std::path::Path::new(exe), args))
}
pub(crate) fn run_owned(s: &str, target: &std::path::Path) -> bool {
    command_parts(s).is_some_and(|(exe, _)| same_target(exe, target))
}
pub(crate) fn normalized(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_start_matches(r"\\?\")
        .trim_end_matches('\\')
        .to_lowercase()
}
pub(crate) fn same_target(a: &std::path::Path, b: &std::path::Path) -> bool {
    if normalized(a) == normalized(b) {
        return true;
    }
    // A launcher may have inherited an 8.3 TEMP prefix. The parent survives
    // file removal, so even post-commit Run entries can be verified exactly.
    #[cfg(windows)]
    if a.is_absolute()
        && b.is_absolute()
        && (a.to_string_lossy().contains('~') || b.to_string_lossy().contains('~'))
        && let (Some(left), Some(right)) = (a.parent(), b.parent())
        && let (Some(file), Some(target)) = (a.file_name(), b.file_name())
        && file.eq_ignore_ascii_case(target)
        && let (Ok(left), Ok(right)) = (dunce::canonicalize(left), dunce::canonicalize(right))
    {
        return normalized(&left) == normalized(&right);
    }
    false
}

#[derive(
    Clone,
    Copy,
    Debug,
    strum::EnumIter,
    strum::EnumString,
    strum::FromRepr,
    strum::EnumProperty,
    strum::IntoStaticStr,
)]
#[repr(u8)]
#[strum(ascii_case_insensitive)]
pub enum Language {
    #[strum(
        to_string = "en",
        serialize = "1033",
        serialize = "en_US",
        props(name = "English", lcid = "1033")
    )]
    English,
    #[strum(
        to_string = "ja",
        serialize = "1041",
        props(name = "日本語", lcid = "1041")
    )]
    Japanese,
    #[strum(
        to_string = "ko",
        serialize = "1042",
        props(name = "한국어", lcid = "1042")
    )]
    Korean,
    #[strum(
        to_string = "ru",
        serialize = "1049",
        props(name = "Русский", lcid = "1049")
    )]
    Russian,
    #[strum(
        to_string = "zh_CN",
        serialize = "zh-CN",
        serialize = "2052",
        serialize = "zh-Hans",
        props(name = "简体中文", lcid = "2052")
    )]
    SimplifiedChinese,
    #[strum(
        to_string = "zh_TW",
        serialize = "zh-TW",
        serialize = "1028",
        serialize = "zh-Hant",
        props(name = "繁體中文", lcid = "1028")
    )]
    TraditionalChinese,
}
impl Language {
    pub fn locale(self) -> &'static str {
        self.into()
    }
    pub fn from_id(id: &str) -> Self {
        id.parse().unwrap_or(Self::English)
    }
    pub fn names<T: From<&'static str>>() -> Vec<T> {
        Self::iter()
            .map(|l| strum::EnumProperty::get_str(&l, "name").unwrap().into())
            .collect()
    }
}
pub fn language_id(language: &str) -> u16 {
    strum::EnumProperty::get_str(&Language::from_id(language), "lcid")
        .unwrap()
        .parse()
        .unwrap()
}
