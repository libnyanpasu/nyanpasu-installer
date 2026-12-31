//! The repair stub is installed in the first file transaction. The ARP entry
//! points at it until every cleanup checkpoint and final file commit succeed.
use super::*;
use crate::{
    detect::{Value, field, uninstall_key},
    model::FileSpec,
    system_state::Task,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DIR: &str = ".nyanpasu-repair";
pub const STUB: &str = ".nyanpasu-repair/uninstall.exe";
pub const RECORD: &str = ".nyanpasu-repair/record.json";
const PENDING: &str = "PendingCleanup";

#[derive(Default)]
pub(super) struct RepairFiles(Vec<(&'static str, Vec<u8>)>);
impl RepairFiles {
    pub fn build(plan: &Plan, cx: &mut Context<'_>, payload: &mut dyn Payload) -> io::Result<Self> {
        let dir = &plan.choices.directory;
        for path in [RECORD, STUB] {
            cx.fs.validate_path(dir, path)?;
            if cx.fs.exists(&dir.join(path))? {
                return Err(io::Error::other("repair path already occupied"));
            }
        }
        let stub = match payload.repair_stub()? {
            Some(bytes) => bytes,
            None => cx
                .fs
                .read_file(&dir.join("uninstall.exe"))?
                .ok_or_else(|| io::Error::other("missing uninstaller"))?,
        };
        let old = plan.existing.as_ref().unwrap();
        let mut record = match &old.kind {
            InstallKind::Recorded(record) => (**record).clone(),
            _ => InstallRecord {
                // There are no trusted hashes for a legacy inventory.
                format_version: 2,
                main_binary_name: old.main_binary.clone(),
                product_version: old.version.to_string(),
                installed_paths: plan.previous_files(),
                hashes: Default::default(),
                ..plan.record()
            },
        };
        record.installer = plan.manifest.plugins.installer_options();
        Ok(Self(vec![
            (STUB, stub),
            (RECORD, record.to_json().map_err(io::Error::other)?),
        ]))
    }
    pub fn specs(&self) -> Vec<FileSpec> {
        self.0
            .iter()
            .map(|(name, b)| FileSpec {
                path: (*name).into(),
                len: b.len() as u64,
                sha256: Sha256::digest(b).into(),
            })
            .collect()
    }
}
impl Payload for RepairFiles {
    fn extract(&mut self, index: usize, out: &mut dyn io::Write) -> io::Result<()> {
        out.write_all(&self.0[index].1)
    }
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Cleanup {
    original: Option<[u8; 32]>,
    instance: String,
    sid: String,
    pub final_files: Vec<String>,
    pub machine: Vec<Task>,
    pub user: Vec<Task>,
    pub remove_data: bool,
    pub after_done: bool,
}
fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

impl Cleanup {
    pub fn matches_original(&self, bytes: Option<&[u8]>) -> bool {
        (self.after_done && bytes.is_none()) || self.original == bytes.map(fingerprint)
    }
    pub fn load(plan: &Plan, cx: &mut Context<'_>) -> io::Result<Option<Self>> {
        let key = cx
            .registry
            .read_key(
                plan.choices.scope.into(),
                &uninstall_key(&plan.manifest.product),
            )?
            .unwrap_or_default();
        match field(&key, PENDING) {
            None => Ok(None),
            Some(Value::Raw { kind: 3, bytes }) => serde_json::from_slice(bytes)
                .map(Some)
                .map_err(io::Error::other),
            _ => Err(io::Error::other("invalid pending cleanup state")),
        }
    }
    pub fn prepare(
        plan: &Plan,
        cx: &mut Context<'_>,
        scratch: UninstallScratch,
        previous: Option<Self>,
    ) -> io::Result<Self> {
        let instance = InstallRecord::instance_id(
            &plan.manifest.product.identifier,
            plan.choices.scope,
            &plan.choices.directory,
        );
        let sid = cx
            .registry
            .interactive_account()
            .or_else(|_| cx.registry.account())?;
        if let Some(mut saved) = previous {
            if plan.update || saved.instance != instance || saved.sid != sid {
                return Err(io::Error::other("pending cleanup identity mismatch"));
            }
            if saved.final_files.iter().any(|f| {
                !f.eq_ignore_ascii_case("uninstall.exe")
                    && !f.eq_ignore_ascii_case(&plan.existing.as_ref().unwrap().main_binary)
            }) {
                return Err(io::Error::other("invalid final cleanup inventory"));
            }
            // Never execute a task only because it appeared in persisted JSON.
            // Fresh probes revalidate SCM, Run and protocol owners on every retry.
            // An absent SCM entry does not prove cleanup finished. Recheck
            // the configured service in the broker even if the ACL is gone.
            if saved.machine.iter().any(|t| {
                matches!(t, Task::RemoveService { .. }) && scratch.service.as_ref() != Some(t)
            }) {
                return Err(io::Error::other("pending service identity changed"));
            }
            saved
                .machine
                .retain(|t| scratch.machine.contains(t) || scratch.service.as_ref() == Some(t));
            saved.user.retain(|t| scratch.user.contains(t));
            return Ok(saved);
        }
        // Keep the image when an integration needs its 8.3 mapping.
        // Windows cannot reproduce the mapping after deletion.
        let mut final_files = vec!["uninstall.exe".to_owned()];
        let image = plan.installed_image();
        if scratch
            .machine
            .iter()
            .chain(&scratch.user)
            .any(|task| matches!(task,Task::RemoveProtocol{executable,..} if *executable!=image))
        {
            final_files.push(plan.existing.as_ref().unwrap().main_binary.clone());
        }
        Ok(Self {
            original: cx
                .fs
                .read_file(&plan.choices.directory.join(transaction::RECORD_NAME))?
                .as_deref()
                .map(fingerprint),
            final_files,
            instance,
            sid,
            machine: scratch.machine,
            user: scratch.user,
            remove_data: plan.choices.remove_data,
            after_done: false,
        })
    }
    fn value(&self) -> io::Result<Value> {
        Ok(Value::Raw {
            kind: 3,
            bytes: serde_json::to_vec(self).map_err(io::Error::other)?,
        })
    }
    pub fn publish(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        journal: &mut HookJournal,
    ) -> io::Result<()> {
        let path = uninstall_key(&plan.manifest.product);
        let hive = plan.choices.scope.into();
        let mut key = cx.registry.read_key(hive, &path)?.unwrap_or_default();
        let cmd = format!(
            "\"{}\"",
            plan.choices
                .directory
                .join(DIR)
                .join("uninstall.exe")
                .display()
        );
        key.retain(|name, _| {
            ![
                "InstallLocation",
                "UninstallString",
                "QuietUninstallString",
                PENDING,
            ]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
        });
        key.insert(
            "InstallLocation".into(),
            Value::String(plan.choices.directory.display().to_string()),
        );
        key.insert("UninstallString".into(), Value::String(cmd.clone()));
        key.insert(
            "QuietUninstallString".into(),
            Value::String(format!("{cmd} /S")),
        );
        key.insert(PENDING.into(), self.value()?);
        journal
            .registry(cx.registry, hive, path, Some(key))
            .map_err(io::Error::other)
    }
    pub fn save(&self, plan: &Plan, cx: &mut Context<'_>) -> io::Result<()> {
        cx.registry.set_value(
            plan.choices.scope.into(),
            &uninstall_key(&plan.manifest.product),
            PENDING,
            &self.value()?,
        )
    }
}

/// Last checkpoint survives removal of the ARP key. Never replay cleanup
/// tasks from disk, and never delete a replacement file on a later run.
const RETIRED: &str = ".nyanpasu-repair/retired.json";
#[derive(Serialize, Deserialize)]
struct Retirement {
    instance: String,
    sid: String,
    stub: [u8; 32],
    record: [u8; 32],
}

fn digest_file(
    fs: &mut dyn transaction::Fs,
    root: &std::path::Path,
    path: &str,
) -> io::Result<Option<[u8; 32]>> {
    fs.validate_path(root, path)?;
    Ok(fs.read_file(&root.join(path))?.as_deref().map(fingerprint))
}

impl Retirement {
    fn load(
        fs: &mut dyn transaction::Fs,
        root: &std::path::Path,
        identifier: &str,
        scope: crate::Scope,
    ) -> io::Result<Option<Self>> {
        fs.validate_path(root, RETIRED)?;
        let Some(bytes) = fs.read_file(&root.join(RETIRED))? else {
            return Ok(None);
        };
        let retired: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if retired.instance != InstallRecord::instance_id(identifier, scope, root)
            || fs.exists(&root.join(transaction::RECORD_NAME))?
            || fs.exists(&root.join("uninstall.exe"))?
            || digest_file(fs, root, STUB)?.is_some_and(|h| h != retired.stub)
            || digest_file(fs, root, RECORD)?.is_some_and(|h| h != retired.record)
        {
            return Err(io::Error::other("retired installation changed"));
        }
        Ok(Some(retired))
    }
}

/// A still-runnable repair stub may resume after the ARP key disappeared.
pub fn retired_entry(
    fs: &mut dyn transaction::Fs,
    root: &std::path::Path,
    identifier: &str,
    scope: crate::Scope,
) -> io::Result<bool> {
    Ok(Retirement::load(fs, root, identifier, scope)?.is_some()
        && fs.exists(&root.join(STUB))?
        && fs.exists(&root.join(RECORD))?)
}

impl Cleanup {
    pub fn retire(&self, plan: &Plan, cx: &mut Context<'_>) -> io::Result<()> {
        let root = &plan.choices.directory;
        let retired = Retirement {
            instance: self.instance.clone(),
            sid: self.sid.clone(),
            stub: digest_file(cx.fs, root, STUB)?.ok_or(io::ErrorKind::NotFound)?,
            record: digest_file(cx.fs, root, RECORD)?.ok_or(io::ErrorKind::NotFound)?,
        };
        cx.fs.validate_path(root, RETIRED)?;
        cx.fs.write_file(
            &root.join(RETIRED),
            &mut serde_json::to_vec(&retired)
                .map_err(io::Error::other)?
                .as_slice(),
        )?;
        finish_retirement(plan, cx).map(|_| ())
    }
}

pub(super) fn finish_retirement(plan: &Plan, cx: &mut Context<'_>) -> io::Result<bool> {
    let root = &plan.choices.directory;
    let product = &plan.manifest.product;
    let scope = plan.choices.scope;
    let Some(retired) = Retirement::load(cx.fs, root, &product.identifier, scope)? else {
        return Ok(false);
    };
    if retired.sid
        != cx
            .registry
            .interactive_account()
            .or_else(|_| cx.registry.account())?
    {
        return Err(io::Error::other("retired cleanup account mismatch"));
    }
    let key = uninstall_key(product);
    if cx.registry.read_key(scope.into(), &key)?.is_some() {
        let saved = Cleanup::load(plan, cx)?
            .filter(|s| s.after_done && s.instance == retired.instance && s.sid == retired.sid);
        if saved.is_none() {
            return Err(io::Error::other("retired registration changed"));
        }
        cx.registry.write_key(scope.into(), &key, None)?;
    }
    if let Err(error) =
        transaction::defer_committed(cx.fs, root, &plan.manifest.plugins.preserve_running)
    {
        cx.events.emit(Event::Warning {
            phase: Phase::AfterUninstall,
            plugin: "DeferredCleanup",
            technical: error.to_string(),
        });
    }
    for path in [STUB, RECORD, RETIRED] {
        cx.fs.remove_file(&root.join(path))?;
    }
    cx.fs.remove_empty_dir(&root.join(DIR))?;
    Ok(true)
}
