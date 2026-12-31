//! All effects stay in memory. No test constructs a platform adapter or real identity.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use nyanpasu_installer_core::{
    cli::{Args, UiMode},
    detect::{self, Hive, Key, Registry, Value},
    engine::{Context, Engine, Mode, Phase, Plan, Plugin, PluginError},
    events::{Answer, Detail, Event, Events, Prompt, Prompter, StepKind},
    integration::{Shell, Shortcut, ShortcutLocation},
    model::*,
    plugins::{self, Commands, Folders, Processes, RunAs, WebView},
    system_state::{BatchOutcome, BatchResult, Task, TaskContext, TaskOutcome},
    transaction::{self, Fs, Payload, Transaction},
    wizard::{Access, Defaults, FailureKind, Screen, StartAction, Wizard, Workflow},
};
use sha2::{Digest, Sha256};
use strum::IntoEnumIterator;

fn injected() -> io::Error {
    io::Error::other("injected failure")
}
fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

#[derive(Clone, Default)]
struct MemoryFs {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    calls: Vec<&'static str>,
    fail_at: Option<usize>,
    reject_paths: bool,
    die_at: Option<usize>,
    locked_tree: Option<String>,
    locked_file: Option<String>,
}
impl MemoryFs {
    fn tick(&mut self, operation: &'static str) -> io::Result<()> {
        self.calls.push(operation);
        if self.die_at == Some(self.calls.len()) {
            self.die_at = None;
            panic!("simulated process death");
        }
        if self.fail_at == Some(self.calls.len()) {
            self.fail_at = None;
            return Err(injected());
        }
        Ok(())
    }
    fn seed(&mut self, path: impl AsRef<Path>, bytes: &[u8]) {
        for parent in path.as_ref().ancestors().skip(1) {
            self.dirs.insert(path_key(parent));
        }
        self.files.insert(path_key(path.as_ref()), bytes.into());
    }
    fn bytes(&self, name: &str) -> Option<&[u8]> {
        self.files
            .get(&path_key(Path::new(name)))
            .map(Vec::as_slice)
    }
    fn snapshot(&self) -> (BTreeMap<String, Vec<u8>>, BTreeSet<String>) {
        (self.files.clone(), self.dirs.clone())
    }
}
impl Fs for MemoryFs {
    fn lock_install(&mut self, _: &Path) -> io::Result<()> {
        Ok(())
    }
    fn unlock_install(&mut self) {}
    fn children(&mut self, root: &Path) -> io::Result<Vec<PathBuf>> {
        let prefix = format!("{}/", path_key(root));
        Ok(self
            .dirs
            .iter()
            .filter(|p| p.starts_with(&prefix) && !p[prefix.len()..].contains('/'))
            .map(PathBuf::from)
            .collect())
    }
    fn work_dir(&mut self, root: &Path) -> io::Result<PathBuf> {
        let mut n = 0;
        loop {
            let p = root.join(format!(".nyanpasu-txn-{n}"));
            if !self.dirs.contains(&path_key(&p)) {
                self.create_dir(&p)?;
                return Ok(p);
            }
            n += 1;
        }
    }
    fn normalize(&mut self, path: &Path) -> io::Result<PathBuf> {
        Ok(path_key(path).into())
    }

    fn create_file(&mut self, path: &Path) -> io::Result<Box<dyn Write + '_>> {
        self.tick("create_file")?;
        let data = self.files.entry(path_key(path)).or_default();
        data.clear();
        Ok(Box::new(data))
    }
    fn exists(&mut self, path: &Path) -> io::Result<bool> {
        self.tick("exists")?;
        let p = path_key(path);
        Ok(self.files.contains_key(&p) || self.dirs.contains(&p))
    }
    fn read_file(&mut self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        self.tick("read")?;
        Ok(self.files.get(&path_key(path)).cloned())
    }
    fn validate_path(&mut self, _: &Path, _: &str) -> io::Result<()> {
        self.tick("validate")?;
        if self.reject_paths {
            Err(injected())
        } else {
            Ok(())
        }
    }
    fn create_dir(&mut self, path: &Path) -> io::Result<()> {
        self.tick("mkdir")?;
        let p = path_key(path);
        if self.files.contains_key(&p) || !self.dirs.insert(p) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }
    fn write_file(&mut self, path: &Path, reader: &mut dyn Read) -> io::Result<()> {
        self.tick("write")?;
        let mut bytes = Vec::new();
        let mut buf = [0; 3];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(e) => {
                    self.files.insert(path_key(path), bytes);
                    return Err(e);
                }
            }
        }
        self.files.insert(path_key(path), bytes);
        Ok(())
    }
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.tick("rename")?;
        let from = path_key(from);
        let to = path_key(to);
        if self.files.contains_key(&to) || self.dirs.contains(&to) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let bytes = self.files.remove(&from).ok_or(io::ErrorKind::NotFound)?;
        self.files.insert(to, bytes);
        Ok(())
    }
    fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        self.tick("remove_file")?;
        if self.locked_file.as_ref() == Some(&path_key(path)) {
            return Err(injected());
        }
        self.files.remove(&path_key(path));
        Ok(())
    }
    fn remove_empty_dir(&mut self, path: &Path) -> io::Result<()> {
        self.tick("rmdir")?;
        let p = path_key(path);
        let prefix = format!("{p}/");
        if !self.files.keys().any(|k| k.starts_with(&prefix))
            && !self.dirs.iter().any(|k| k.starts_with(&prefix))
        {
            self.dirs.remove(&p);
        }
        Ok(())
    }
    fn remove_tree(&mut self, path: &Path) -> io::Result<()> {
        self.tick("remove_tree")?;
        if self
            .locked_tree
            .as_ref()
            .is_some_and(|locked| locked.starts_with(&path_key(path)))
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let p = path_key(path);
        let prefix = format!("{p}/");
        self.files.retain(|k, _| k != &p && !k.starts_with(&prefix));
        self.dirs.retain(|k| k != &p && !k.starts_with(&prefix));
        Ok(())
    }
}

#[derive(Default)]
struct MemoryRegistry {
    unreadable: Option<String>,
    path_race: Option<Value>,
    env_reads: usize,
    sid: String,
    die_after: Option<usize>,
    vc_after: Option<Key>,
    vc_reads: usize,
    keys: BTreeMap<(Hive, String), Key>,
    writes: usize,
    fail_at: Option<usize>,
    removed: Vec<(Hive, String, Option<String>)>,
}
impl Registry for MemoryRegistry {
    fn account(&self) -> io::Result<String> {
        Ok(self.sid.clone())
    }
    fn subkeys(&mut self, hive: Hive, path: &str) -> io::Result<Vec<String>> {
        Ok(self
            .keys
            .keys()
            .filter(|(h, _)| *h == hive)
            .filter_map(|(_, p)| p.strip_prefix(&format!("{path}\\")).map(str::to_owned))
            .collect())
    }
    fn read_key(&mut self, hive: Hive, path: &str) -> io::Result<Option<Key>> {
        if self.unreadable.as_deref() == Some(path) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if path == "Environment" {
            self.env_reads += 1;
            if self.env_reads == 2
                && let Some(value) = self.path_race.take()
            {
                self.keys
                    .entry((hive, path.into()))
                    .or_default()
                    .insert("PATH".into(), value);
            }
        }
        if path.contains("VisualStudio") {
            self.vc_reads += 1;
            if self.vc_reads > 1 && self.vc_after.is_some() {
                return Ok(self.vc_after.clone());
            }
        }
        Ok(self.keys.get(&(hive, path.into())).cloned())
    }
    fn write_key(&mut self, hive: Hive, path: &str, key: Option<&Key>) -> io::Result<()> {
        self.writes += 1;
        if self.fail_at == Some(self.writes) {
            self.fail_at = None;
            return Err(injected());
        }
        if let Some(key) = key {
            self.keys.insert((hive, path.into()), key.clone());
        } else {
            self.keys.remove(&(hive, path.into()));
        }
        if self.die_after == Some(self.writes) {
            self.die_after = None;
            panic!("simulated process death after registry write")
        }
        Ok(())
    }
    fn remove_value(&mut self, hive: Hive, path: &str, name: &str) -> io::Result<()> {
        self.removed.push((hive, path.into(), Some(name.into())));
        if let Some(key) = self.keys.get_mut(&(hive, path.into())) {
            key.remove(name);
        }
        Ok(())
    }
    fn remove_tree(&mut self, hive: Hive, path: &str) -> io::Result<()> {
        self.removed.push((hive, path.into(), None));
        self.keys.remove(&(hive, path.into()));
        Ok(())
    }
}

#[derive(Default)]
struct MemoryShell {
    links: BTreeMap<(bool, ShortcutLocation, String), Shortcut>,
    writes: usize,
    fail_at: Option<usize>,
}
impl Shell for MemoryShell {
    fn read_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
    ) -> io::Result<Option<Shortcut>> {
        Ok(self
            .links
            .get(&(scope == Scope::AllUsers, location, name.into()))
            .cloned())
    }
    fn write_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
        link: Option<&Shortcut>,
    ) -> io::Result<()> {
        self.writes += 1;
        if self.fail_at == Some(self.writes) {
            self.fail_at = None;
            return Err(injected());
        }
        let key = (scope == Scope::AllUsers, location, name.into());
        if let Some(link) = link {
            self.links.insert(key, link.clone());
        } else {
            self.links.remove(&key);
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeProcesses {
    calls: Vec<(&'static str, Scope)>,
    running: Vec<String>,
    locks: Vec<String>,
    fail: bool,
    requested: Vec<String>,
}
impl Processes for FakeProcesses {
    fn graceful_stop(&mut self, names: &[String], scope: Scope, _: Duration) -> io::Result<bool> {
        self.calls.push(("graceful", scope));
        self.requested = names.to_vec();
        if self.fail {
            Err(injected())
        } else {
            Ok(self.running.is_empty())
        }
    }
    fn wait_for_exit(&mut self, _: &Path, scope: Scope, timeout: Duration) -> io::Result<bool> {
        assert_eq!(timeout, Duration::from_secs(5));
        self.calls.push(("wait", scope));
        if self.fail {
            Err(injected())
        } else {
            Ok(false)
        }
    }
    fn locking(&mut self, _: &Path, scope: Scope) -> io::Result<Vec<String>> {
        self.calls.push(("locks", scope));
        Ok(self.locks.clone())
    }
    fn running(&mut self, names: &[String], scope: Scope) -> io::Result<Vec<String>> {
        self.calls.push(("names", scope));
        self.requested = names.to_vec();
        Ok(self.running.clone())
    }
    fn close_locked(&mut self, _: &Path, scope: Scope) -> io::Result<()> {
        self.calls.push(("close", scope));
        self.locks.clear();
        Ok(())
    }
    fn terminate(&mut self, _: &[String], scope: Scope) -> io::Result<()> {
        self.calls.push(("kill", scope));
        self.running.clear();
        Ok(())
    }
}

#[derive(Default)]
struct FakeCommands {
    tasks: Vec<(Vec<Task>, TaskContext)>,
    pending: bool,
    declined: bool,
    calls: Vec<(PathBuf, Vec<String>, RunAs)>,
    legacy: Vec<(PathBuf, PathBuf)>,
    launches: Vec<(PathBuf, String, PathBuf)>,
    exit: i32,
    fail: bool,
}
impl Commands for FakeCommands {
    fn task_pending(&mut self, _: &Task) -> io::Result<bool> {
        Ok(self.pending)
    }
    fn tasks(&mut self, tasks: &[Task], context: TaskContext) -> io::Result<BatchOutcome> {
        self.tasks.push((tasks.to_vec(), context));
        if self.declined {
            return Ok(BatchOutcome::Declined);
        }
        if self.fail {
            return Err(injected());
        }
        Ok(BatchOutcome::Completed(BatchResult {
            exit_code: self.exit,
            outcomes: tasks
                .iter()
                .map(|task| TaskOutcome {
                    vc_exit_code: matches!(task, Task::InstallVcRuntime { .. })
                        .then_some(self.exit),
                    task: task.clone(),
                    result: if self.exit == 0 || matches!(task, Task::InstallVcRuntime { .. }) {
                        Ok("removed".into())
                    } else {
                        Err("injected task failure".into())
                    },
                })
                .collect(),
        }))
    }

    fn run(&mut self, exe: &Path, args: &[&str], run_as: RunAs) -> io::Result<i32> {
        self.calls.push((
            exe.into(),
            args.iter().map(|s| (*s).into()).collect(),
            run_as,
        ));
        if self.fail {
            Err(injected())
        } else {
            Ok(self.exit)
        }
    }
    fn legacy_uninstall(&mut self, exe: &Path, dir: &Path) -> io::Result<i32> {
        self.legacy.push((exe.into(), dir.into()));
        Ok(self.exit)
    }
    fn launch_unelevated(&mut self, exe: &Path, args: &str, dir: &Path) -> io::Result<()> {
        self.launches.push((exe.into(), args.into(), dir.into()));
        if self.fail { Err(injected()) } else { Ok(()) }
    }
}

#[derive(Default)]
struct FakeFolders {
    templates: Vec<String>,
}
impl Folders for FakeFolders {
    fn resolve(&mut self, template: &str) -> io::Result<PathBuf> {
        self.templates.push(template.into());
        Ok(template
            .replace("{ProgramData}", "/data")
            .replace("{AppData}", "/roaming")
            .replace("{LocalAppData}", "/local")
            .into())
    }
}
#[derive(Default)]
struct FakeWebView {
    missing_after_success: bool,
    installed: bool,
    detects: usize,
    installs: Vec<WebViewMode>,
    fail: bool,
}
impl WebView for FakeWebView {
    fn installed(&mut self) -> io::Result<Option<String>> {
        self.detects += 1;
        Ok(self.installed.then(|| "123.0.0.0".into()))
    }
    fn obtain(&mut self, mode: &WebViewMode, _: &mut dyn Events) -> io::Result<PathBuf> {
        self.installs.push(mode.clone());
        Ok("/temp/webview.exe".into())
    }
    fn install(&mut self, _: &Path, _: &mut dyn Events) -> io::Result<()> {
        self.installed = !self.fail && !self.missing_after_success;
        if self.fail { Err(injected()) } else { Ok(()) }
    }
}
#[derive(Default)]
struct FakeEvents {
    events: Vec<Event>,
    cancel: bool,
    cancel_phase: Option<Phase>,
    cancel_copy: bool,
}
impl Events for FakeEvents {
    fn emit(&mut self, event: Event) {
        if matches!(&event, Event::Phase(p) if Some(*p) == self.cancel_phase)
            || (self.cancel_copy
                && matches!(&event, Event::Progress { detail: Detail::Copying { .. }, done, .. } if *done > 0))
        {
            self.cancel = true;
        }
        self.events.push(event);
    }
    fn cancelled(&self) -> bool {
        self.cancel
    }
}
#[derive(Default)]
struct FakePrompter {
    prompts: Vec<Prompt>,
    decline: bool,
}
impl Prompter for FakePrompter {
    fn ask(&mut self, prompt: Prompt) -> Answer {
        let runtime = prompt == Prompt::VcRuntimeFailed;
        self.prompts.push(prompt);
        if self.decline {
            Answer::Cancel
        } else if runtime {
            Answer::Continue
        } else {
            Answer::Terminate
        }
    }
}
#[derive(Default)]
struct FakePayload {
    entries: Vec<Vec<u8>>,
    fail: bool,
    fail_finish: bool,
}
impl Payload for FakePayload {
    fn extract(&mut self, index: usize, output: &mut dyn Write) -> io::Result<()> {
        if self.fail {
            Err(injected())
        } else {
            for chunk in self.entries[index].chunks(3) {
                output.write_all(chunk)?;
            }
            Ok(())
        }
    }
    fn finish(&mut self) -> io::Result<()> {
        if self.fail_finish {
            Err(injected())
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
struct World {
    fs: MemoryFs,
    registry: MemoryRegistry,
    shell: MemoryShell,
    processes: FakeProcesses,
    commands: FakeCommands,
    folders: FakeFolders,
    webview: FakeWebView,
    vc_runtime: FakeVcRuntime,
    events: FakeEvents,
    prompter: FakePrompter,
    payload: FakePayload,
}
impl World {
    fn execute(
        &mut self,
        engine: &Engine,
        plan: &Plan,
    ) -> Result<(), nyanpasu_installer_core::engine::Error> {
        let mut payload = std::mem::take(&mut self.payload);
        let result = engine.execute(plan, &mut self.context(), &mut payload);
        self.payload = payload;
        result
    }

    fn context(&mut self) -> Context<'_> {
        nyanpasu_installer_core::engine::EffectPorts {
            fs: &mut self.fs,
            registry: &mut self.registry,
            shell: &mut self.shell,
            processes: &mut self.processes,
            commands: &mut self.commands,
            folders: &mut self.folders,
            webview: &mut self.webview,
            vc_runtime: &mut self.vc_runtime,
            events: &mut self.events,
            prompter: &mut self.prompter,
        }
        .into()
    }
    fn setup() -> (Self, Plan) {
        let mut world = Self::default();
        let entries = [
            ("new.exe", b"new executable".as_slice()),
            ("resources/item.dat", b"new resource"),
            ("uninstall.exe", b"new stub"),
        ];
        world.payload.entries = entries.iter().map(|(_, bytes)| bytes.to_vec()).collect();
        let manifest = Manifest {
            product: Product {
                name: "B1 Test Product".into(),
                manufacturer: "B1 Tests".into(),
                identifier: "invalid.test.b1".into(),
                version: "2.0.0".parse().unwrap(),
                main_binary: "new.exe".into(),
            },
            install_mode: InstallMode::Both,
            allow_downgrades: true,
            has_license: false,
            files: entries
                .iter()
                .map(|(name, bytes)| FileSpec {
                    path: (*name).into(),
                    len: bytes.len() as u64,
                    sha256: Sha256::digest(bytes).into(),
                })
                .collect(),
            plugins: PluginOptions {
                preserve_running: vec![],
                license_name: None,
                cli_path: false,
                graceful: vec![],
                graceful_timeout_ms: 10000,
                system_proxy: Default::default(),
                dir_pointer: None,
                processes: vec!["test-core.exe".into()],
                service: None,
                app_data: vec!["{AppData}/b1-test".into(), "{LocalAppData}/b1-test".into()],
                protocols: vec!["b1-test".into()],
                run_value: Some("Test autorun".into()),
                webview: WebViewMode::Fixed,
                vc_runtime: None,
            },
        };
        let choices = Choices {
            scope: Scope::CurrentUser,
            directory: "/install".into(),
            maintenance: Maintenance::Overwrite,
            options: nyanpasu_installer_core::options::defaults(&Default::default(), false, None),
            remove_data: false,
            launch_after: false,
            language: "en".into(),
        };
        let plan = Plan {
            mode: Mode::Install,
            args: Args::default(),
            choices,
            manifest,
            existing: None,
            update: false,
        };
        (world, plan)
    }
    fn seed_inventory(&mut self, plan: &Plan) {
        let path = plan.choices.directory.join("install-manifest.json");
        match &plan.existing.as_ref().unwrap().kind {
            InstallKind::Recorded(record) => self.fs.seed(path, &record.to_json().unwrap()),
            InstallKind::Nsis => {
                self.fs.files.remove(&path_key(&path));
            }
            InstallKind::KnownFiles(_) => self.fs.seed(path, b"bad record"),
        }
    }

    fn upgrade() -> (Self, Plan) {
        let (mut world, mut plan) = Self::setup();
        let record = InstallRecord {
            product_version: "1.0.0".into(),
            main_binary_name: "old.exe".into(),
            hashes: [
                "old.exe",
                "resources/item.dat",
                "obsolete.dat",
                "uninstall.exe",
            ]
            .into_iter()
            .map(|n| (n.into(), [0; 32]))
            .collect(),
            extensions: vec![serde_json::json!({"future":{"value":7}})],
            installed_paths: vec![
                "old.exe".into(),
                "resources/item.dat".into(),
                "obsolete.dat".into(),
                "uninstall.exe".into(),
            ],
            ..plan.record()
        };
        for name in &record.installed_paths {
            world.fs.seed(
                plan.choices.directory.join(name),
                format!("old {name}").as_bytes(),
            );
        }
        world.fs.seed("/install/user.txt", b"user data");
        world
            .fs
            .seed("/install/install-manifest.json", &record.to_json().unwrap());
        plan.existing = Some(ExistingInstall {
            scope: Scope::CurrentUser,
            directory: "/install".into(),
            version: record.product_version.parse().unwrap(),
            main_binary: "old.exe".into(),
            kind: InstallKind::Recorded(Box::new(record)),
        });
        plan.update = true;
        world.registry.keys.insert(
            (
                Hive::CurrentUser,
                detect::uninstall_key(&plan.manifest.product),
            ),
            [("DisplayVersion".into(), Value::String("1.0.0".into()))].into(),
        );
        for location in ShortcutLocation::iter() {
            world.shell.links.insert(
                (false, location, plan.manifest.product.name.clone()),
                Shortcut {
                    target: "/install/old.exe".into(),
                    arguments: "--old".into(),
                    app_user_model_id: "old.id".into(),
                },
            );
        }
        (world, plan)
    }
}

fn defaults() -> Defaults {
    Defaults {
        current_user: "/user/app".into(),
        all_users: "/machine/app".into(),
        language: "en".into(),
    }
}
fn apply(world: &mut World, plan: &Plan) -> Result<Transaction, transaction::Error> {
    let record = plan.record();
    Transaction::apply(
        &mut world.fs,
        &mut world.payload,
        &mut world.events,
        transaction::ChangeSet {
            root: &plan.choices.directory,
            files: &plan.manifest.files,
            old_files: &plan.previous_files(),
            new_record: Some(&record),
        },
    )
}

#[test]
fn every_transaction_operation_failure_restores_exact_files_and_directories() {
    let (mut baseline, plan) = World::upgrade();
    let tx = apply(&mut baseline, &plan).unwrap();
    let calls = baseline.fs.calls.clone();
    assert!(
        tx.rollback(&mut baseline.fs, &mut baseline.events)
            .is_empty()
    );
    for fail_at in 1..=calls.len() {
        let (mut world, plan) = World::upgrade();
        let before = world.fs.snapshot();
        world.fs.fail_at = Some(fail_at);
        let result = apply(&mut world, &plan);
        assert!(result.is_err(), "{fail_at}: {}", calls[fail_at - 1]);
        assert_eq!(
            world.fs.snapshot(),
            before,
            "{fail_at}: {}",
            calls[fail_at - 1]
        );
    }
}

#[test]
fn fresh_install_failures_remove_created_directories() {
    let (mut baseline, plan) = World::setup();
    let tx = apply(&mut baseline, &plan).unwrap();
    let count = baseline.fs.calls.len();
    tx.commit(&mut baseline.fs);
    for fail_at in 1..=count {
        let (mut world, plan) = World::setup();
        world.fs.fail_at = Some(fail_at);
        assert!(apply(&mut world, &plan).is_err(), "{fail_at}");
        assert!(world.fs.files.is_empty(), "{fail_at}");
        assert!(world.fs.dirs.is_empty(), "{fail_at}: {:?}", world.fs.dirs);
    }
}

#[test]
fn corruption_truncation_payload_codec_and_cancellation_fail_before_commit() {
    for scenario in [0, 1, 2, 3, 5, 6] {
        let (mut world, plan) = World::upgrade();
        let before = world.fs.snapshot();
        match scenario {
            0 => world.payload.entries[0][0] ^= 1,
            1 => {
                world.payload.entries[0].pop();
            }
            2 => world.payload.entries[0].push(0),
            3 => world.payload.fail = true,
            5 => world.events.cancel_copy = true,
            6 => world.payload.fail_finish = true,
            _ => unreachable!(),
        }
        assert!(apply(&mut world, &plan).is_err(), "scenario {scenario}");
        assert_eq!(world.fs.snapshot(), before, "scenario {scenario}");
        if scenario < 5 {
            assert!(
                !world
                    .events
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::FileExtracted { .. }))
            );
        }
    }
}

#[test]
fn copy_step_starts_before_its_first_file() {
    let (mut world, plan) = World::upgrade();
    apply(&mut world, &plan).unwrap();
    let events = &world.events.events;
    let position = |f: fn(&Event) -> bool| events.iter().position(f).unwrap();
    assert!(
        position(|e| matches!(
            e,
            Event::Progress {
                step: StepKind::CopyFiles,
                ..
            }
        )) < position(|e| matches!(e, Event::FileStarted { .. }))
    );
}

#[test]
fn unsafe_paths_and_existing_transaction_directories_are_untouched() {
    for path in [
        "../escape",
        "/absolute",
        "C:/drive",
        "a\\b",
        "a:stream",
        "x/../y",
        ".nyanpasu-backup/a",
        "INSTALL-MANIFEST.JSON",
        "NUL.txt",
        "com1.exe",
        "space ",
        "dot.",
    ] {
        let (mut world, mut plan) = World::upgrade();
        let before = world.fs.snapshot();
        plan.manifest.files[0].path = path.into();
        assert!(apply(&mut world, &plan).is_err(), "{path}");
        assert_eq!(world.fs.snapshot(), before);
    }
    let (mut world, plan) = World::upgrade();
    world.fs.seed("/install/.nyanpasu-backup/recover", b"saved");
    let before = world.fs.snapshot();
    let tx = apply(&mut world, &plan).unwrap();
    tx.rollback(&mut world.fs, &mut world.events);
    assert_eq!(world.fs.snapshot(), before);
    let (mut world, plan) = World::upgrade();
    world.fs.reject_paths = true;
    let before = world.fs.snapshot();
    assert!(apply(&mut world, &plan).is_err());
    assert_eq!(world.fs.snapshot(), before);
}

struct FailPhase(Phase);
impl Plugin for FailPhase {
    fn name(&self) -> &'static str {
        "FailPhase"
    }
    fn on(&self, phase: Phase, _: &Plan, _: &mut Context<'_>) -> Result<(), PluginError> {
        if phase == self.0 {
            Err(Box::new(injected()))
        } else {
            Ok(())
        }
    }
}

#[test]
fn every_phase_obeys_abort_or_warning_policy() {
    for phase in Phase::iter() {
        let (mut world, mut plan) = World::upgrade();
        let before = world.fs.snapshot();
        let registry = world.registry.keys.clone();
        let links = world.shell.links.clone();
        if matches!(phase, Phase::BeforeUninstall | Phase::AfterUninstall) {
            plan.mode = Mode::Uninstall;
        }
        plan.args.ui = UiMode::Passive;
        plan.choices.launch_after = true;
        let engine = Engine::new(vec![Box::new(FailPhase(phase))]);
        let result = engine
            .initialize(&plan, &mut world.context())
            .and_then(|()| world.execute(&engine, &plan));
        if phase == Phase::AfterUninstall {
            assert!(result.is_err());
            assert_eq!(
                world.fs.bytes("/install/user.txt"),
                Some(b"user data".as_slice())
            );
        } else if phase.abortable() {
            assert!(result.is_err(), "{phase:?}");
            assert_eq!(world.fs.snapshot(), before, "{phase:?}");
            assert_eq!(world.registry.keys, registry);
            assert_eq!(world.shell.links, links);
        } else {
            result.unwrap();
            assert!(world.events.events.iter().any(
                |e| matches!(e, Event::Warning { phase: p, plugin: "FailPhase", .. } if *p == phase)
            ));
            if phase == Phase::AfterUninstall {
                assert_eq!(
                    world.fs.bytes("/install/user.txt"),
                    Some(b"user data".as_slice())
                );
            } else {
                assert_eq!(
                    world.fs.bytes("/install/new.exe"),
                    Some(b"new executable".as_slice())
                );
            }
        }
    }
}

#[test]
fn integration_failures_restore_files_registry_and_shortcuts() {
    for (registry_failure, fail_at) in [(true, 1), (true, 2), (true, 3), (false, 1), (false, 2)] {
        let (mut world, plan) = World::upgrade();
        let files = world.fs.snapshot();
        let registry = world.registry.keys.clone();
        let links = world.shell.links.clone();
        if registry_failure {
            world.registry.fail_at = Some(fail_at);
        } else {
            world.shell.fail_at = Some(fail_at);
        }
        assert!(world.execute(&Engine::new(vec![]), &plan).is_err());
        assert_eq!(world.fs.snapshot(), files);
        assert_eq!(world.registry.keys, registry);
        assert_eq!(world.shell.links, links);
    }
}

#[test]
fn install_registry_values_and_shortcut_policy() {
    for scope in Scope::iter() {
        let (mut world, mut plan) = World::setup();
        plan.choices.scope = scope;
        world.execute(&Engine::new(vec![]), &plan).unwrap();
        let key =
            &world.registry.keys[&(scope.into(), detect::uninstall_key(&plan.manifest.product))];
        let scope_name = if scope == Scope::CurrentUser {
            "CurrentUser"
        } else {
            "AllUsers"
        };
        assert_eq!(key[scope_name], Value::String("1".into()));
        assert!(!key.contains_key("MultiUser.InstallMode"));
        assert_eq!(
            key["QuietUninstallString"],
            Value::String(format!(
                "\"{}\" /S",
                plan.choices.directory.join("uninstall.exe").display()
            ))
        );
        assert_eq!(key["EstimatedSize"], Value::Dword(1));
        assert_eq!(key["NoModify"], Value::Dword(1));
        assert_eq!(key["NoRepair"], Value::Dword(1));
        assert_eq!(world.shell.links.len(), 2);
        assert!(
            world
                .shell
                .links
                .values()
                .all(|l| l.app_user_model_id == plan.manifest.product.identifier)
        );
        assert_eq!(
            world.registry.keys[&(
                plan.choices.scope.into(),
                detect::product_key(&plan.manifest.product)
            )]["Installer Language"],
            Value::String("1033".into())
        );
    }
    for (update, no_shortcuts, desktop, expected) in [
        (false, false, false, 1),
        (false, false, true, 2),
        (true, false, true, 0),
        (false, true, true, 0),
    ] {
        let (mut world, mut plan) = World::setup();
        plan.update = update;
        if update {
            assert!(world.execute(&Engine::new(vec![]), &plan).is_err());
            continue;
        }
        plan.args.no_shortcuts = no_shortcuts;
        plan.choices
            .options
            .get_mut("desktop-shortcut")
            .unwrap()
            .checked = desktop;
        world.execute(&Engine::new(vec![]), &plan).unwrap();
        assert_eq!(world.shell.links.len(), expected);
    }
}

#[test]
fn update_cleans_record_difference_retargets_old_binary_and_preserves_integrations() {
    let (mut world, plan) = World::upgrade();
    world
        .execute(&Engine::new(plugins::builtins()), &plan)
        .unwrap();
    assert!(world.fs.bytes("/install/obsolete.dat").is_none());
    assert!(world.fs.bytes("/install/old.exe").is_none());
    assert_eq!(
        world.fs.bytes("/install/user.txt"),
        Some(b"user data".as_slice())
    );
    assert!(
        world
            .shell
            .links
            .values()
            .all(|l| l.target == Path::new("/install/new.exe") && l.arguments == "--old")
    );
    assert!(world.registry.removed.is_empty());
    assert!(world.commands.legacy.is_empty());
    assert_eq!(world.webview.detects, 0);
    let record =
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap();
    assert_eq!(
        record.installed_paths,
        plan.manifest
            .files
            .iter()
            .map(|f| f.path.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn nsis_takeover_uses_current_inventory_plus_old_main_without_running_uninstaller() {
    let (mut world, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().kind = InstallKind::Nsis;
    world.seed_inventory(&plan);
    world
        .fs
        .files
        .remove(&path_key(Path::new("/install/install-manifest.json")));
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    assert!(world.fs.bytes("/install/old.exe").is_none());
    for file in &plan.manifest.files {
        assert!(world.fs.bytes(&format!("/install/{}", file.path)).is_some());
    }
    // A no-longer-configured resource cannot be inferred from an NSIS install.
    assert!(world.fs.bytes("/install/obsolete.dat").is_some());
    assert!(world.commands.legacy.is_empty());
}

#[test]
fn uninstall_deletes_only_recorded_files_and_verified_shortcuts() {
    let (mut world, mut plan) = World::upgrade();
    world.commands.pending = true;
    plan.mode = Mode::Uninstall;
    plan.update = false;
    let desktop = (
        false,
        ShortcutLocation::Desktop,
        plan.manifest.product.name.clone(),
    );
    world.shell.links.get_mut(&desktop).unwrap().target = "/unrelated/application.exe".into();
    world
        .execute(&Engine::new(plugins::builtins()), &plan)
        .unwrap();
    assert_eq!(world.fs.files.len(), 1);
    assert!(world.fs.bytes("/install/user.txt").is_some());
    assert_eq!(world.shell.links.len(), 1);
    assert!(world.shell.links.contains_key(&desktop));
    assert!(!world.registry.keys.contains_key(&(
        Hive::CurrentUser,
        detect::uninstall_key(&plan.manifest.product)
    )));
    assert!(
        world
            .commands
            .tasks
            .iter()
            .any(|(_, context)| *context == TaskContext::User)
    );
    assert!(world.folders.templates.is_empty());
}

#[test]
fn update_uninstall_keeps_service_protocols_data_and_shortcuts() {
    let (mut world, mut plan) = World::upgrade();
    plan.mode = Mode::Uninstall;
    plan.choices.remove_data = true;
    plan.manifest.plugins.service = Some(ServiceOptions {
        name: "nyanpasu-installer-test-service".into(),
        path: "{ProgramData}/b1/service.exe".into(),
        data_dir: "{ProgramData}/b1".into(),
    });
    let links = world.shell.links.clone();
    world
        .execute(&Engine::new(plugins::builtins()), &plan)
        .unwrap();
    assert_eq!(world.shell.links, links);
    assert!(world.commands.calls.is_empty());
    assert!(world.registry.removed.is_empty());
    assert_eq!(world.folders.templates, ["{ProgramData}/b1/service.exe"]);
}

#[test]
fn requested_uninstall_first_uses_legacy_or_internal_update_uninstall() {
    for nsis in [false, true] {
        let (mut world, mut plan) = World::upgrade();
        plan.update = false;
        plan.choices.maintenance = Maintenance::UninstallFirst;
        if nsis {
            plan.existing.as_mut().unwrap().kind = InstallKind::Nsis;
            world.seed_inventory(&plan);
        }
        world
            .execute(&Engine::new(plugins::builtins()), &plan)
            .unwrap();
        assert_eq!(world.commands.legacy.len(), usize::from(nsis));
        assert!(world.registry.removed.is_empty());
        assert!(world.fs.bytes("/install/new.exe").is_some());
    }
}

#[test]
fn process_prompt_policy_and_scope_are_enforced() {
    for ui in UiMode::iter() {
        for scope in Scope::iter() {
            let (mut world, mut plan) = World::setup();
            plan.args.ui = ui;
            plan.choices.scope = scope;
            world.processes.running = vec!["test-core.exe".into()];
            world.processes.locks = vec!["locked-app.exe".into()];
            plugins::stop_processes::StopProcesses
                .on(Phase::StopApp, &plan, &mut world.context())
                .unwrap();
            assert_eq!(
                world.prompter.prompts.len(),
                usize::from(ui == UiMode::Interactive)
            );
            assert_eq!(
                world
                    .processes
                    .calls
                    .iter()
                    .map(|(s, _)| *s)
                    .collect::<Vec<_>>(),
                ["wait", "locks", "names", "close", "names", "kill"]
            );
            assert!(world.processes.calls.iter().all(|(_, s)| *s == scope));
            assert!(
                world
                    .processes
                    .requested
                    .contains(&plan.manifest.product.main_binary)
            );
        }
    }
    let (mut world, plan) = World::setup();
    world.processes.running = vec!["test-core.exe".into()];
    world.prompter.decline = true;
    assert!(
        plugins::stop_processes::StopProcesses
            .on(Phase::BeforeUninstall, &plan, &mut world.context())
            .is_err()
    );
    assert!(
        !world
            .processes
            .calls
            .iter()
            .any(|(s, _)| matches!(*s, "close" | "kill"))
    );
}

#[test]
fn privileged_batch_only_runs_after_commit_and_retains_repair_on_failure() {
    for declined in [false, true] {
        let (mut world, mut plan) = World::upgrade();
        plan.mode = Mode::Uninstall;
        plan.update = false;
        plan.manifest.plugins.service = Some(ServiceOptions {
            name: "test-service".into(),
            path: "{ProgramData}/b1/service.exe".into(),
            data_dir: "{ProgramData}/b1".into(),
        });
        world.commands.pending = true;
        world.commands.declined = declined;
        let result = world.execute(&Engine::new(plugins::builtins()), &plan);
        assert_eq!(result.is_err(), declined);
        assert_eq!(world.commands.tasks[0].1, TaskContext::Elevated);
        assert!(matches!(
            world.commands.tasks[0].0[0],
            Task::RemoveService { .. }
        ));
        assert_eq!(
            world
                .fs
                .exists(&plan.choices.directory.join("uninstall.exe"))
                .unwrap(),
            declined
        );
        assert_eq!(
            world
                .fs
                .exists(&plan.choices.directory.join("install-manifest.json"))
                .unwrap(),
            declined
        );
        assert!(
            !world
                .fs
                .exists(&plan.choices.directory.join("old.exe"))
                .unwrap()
        );
    }
}

#[test]
fn app_data_cleanup_is_opt_in_and_resolved_in_user_context() {
    for remove in [false, true] {
        let (mut world, mut plan) = World::setup();
        plan.choices.remove_data = remove;
        plugins::remove_app_data::RemoveAppData
            .on(Phase::AfterUninstall, &plan, &mut world.context())
            .unwrap();
        assert_eq!(world.commands.tasks.len(), usize::from(remove));
        if remove {
            assert_eq!(world.commands.tasks[0].1, TaskContext::User);
            assert!(
                matches!(&world.commands.tasks[0].0[0], Task::RemoveUserData { dirs, .. } if dirs == &plan.manifest.plugins.app_data)
            );
        }
        assert!(world.folders.templates.is_empty());
    }
}

#[test]
fn graceful_and_proxy_plugins_obey_phases_and_updates() {
    for phase in Phase::iter() {
        for update in [false, true] {
            let (mut world, mut plan) = World::setup();
            plan.update = update;
            plan.manifest.plugins.graceful = vec!["test.exe".into()];
            plan.manifest.plugins.system_proxy.servers = vec!["127.0.0.1:*".into()];
            plugins::graceful_stop::GracefulStop
                .on(phase, &plan, &mut world.context())
                .unwrap();
            assert_eq!(
                !world.processes.calls.is_empty(),
                matches!(phase, Phase::StopApp | Phase::BeforeUninstall)
            );
            plugins::reset_proxy::ResetSystemProxy
                .on(phase, &plan, &mut world.context())
                .unwrap();
            assert_eq!(
                !world.commands.tasks.is_empty(),
                phase == Phase::AfterUninstall && !update
            );
            if !world.commands.tasks.is_empty() {
                assert_eq!(world.commands.tasks[0].1, TaskContext::User);
            }
        }
    }
}

#[test]
fn graceful_timeout_and_task_failures_warn_without_aborting_cleanup() {
    for failed in [false, true] {
        let (mut world, mut plan) = World::setup();
        plan.manifest.plugins.graceful = vec!["test.exe".into()];
        world.processes.running = vec!["test.exe".into()];
        world.processes.fail = failed;
        plugins::graceful_stop::GracefulStop
            .on(Phase::BeforeUninstall, &plan, &mut world.context())
            .unwrap();
        assert!(world.events.events.iter().any(|event| matches!(
            event,
            Event::Warning {
                plugin: "GracefulStop",
                ..
            }
        )));
        world.commands.pending = true;
        world.commands.fail = failed;
        world.commands.exit = 1;
        plan.mode = Mode::Uninstall;
        plan.existing = World::upgrade().1.existing;
        world.seed_inventory(&plan);
        world.fs.seed("/install/uninstall.exe", b"test stub");
        world.processes.fail = false;
        assert!(
            world
                .execute(
                    &Engine::new(vec![Box::new(
                        plugins::remove_integrations::RemoveIntegrations
                    )]),
                    &plan
                )
                .is_err()
        );
        assert!(world.events.events.iter().any(|event| matches!(event,
            Event::Warning { plugin: "RemoveIntegrations", technical, .. } if technical.contains("left"))));
    }
}

#[test]
fn webview_sources_detection_skip_and_failure() {
    for mode in WebViewMode::iter() {
        for update in [false, true] {
            for installed in [false, true] {
                let (mut world, mut plan) = World::setup();
                plan.manifest.plugins.webview = mode.clone();
                plan.update = update;
                world.webview.installed = installed;
                let result = plugins::webview::WebView2.on(
                    Phase::BeforeInstall,
                    &plan,
                    &mut world.context(),
                );
                let detect = !matches!(mode, WebViewMode::Fixed | WebViewMode::None);
                assert_eq!(result.is_err(), update && detect && !installed);
                let install = detect && !installed && !update;
                assert_eq!(
                    world.webview.detects,
                    usize::from(detect) + usize::from(install)
                );
                assert_eq!(world.webview.installs.len(), usize::from(install));
            }
        }
    }
    let (mut world, mut plan) = World::setup();
    plan.manifest.plugins.webview = WebViewMode::Download;
    world.webview.fail = true;
    assert!(
        plugins::webview::WebView2
            .on(Phase::BeforeInstall, &plan, &mut world.context())
            .is_err()
    );
}

#[test]
fn detect_both_scopes_directory_fallback_records_and_prereleases() {
    let (mut world, plan) = World::setup();
    for scope in Scope::iter() {
        let dir = if scope == Scope::CurrentUser {
            "/user/app"
        } else {
            "/machine/app"
        };
        let key: Key = [
            ("DisplayVersion", "2.0.0-alpha+abc"),
            ("MainBinaryName", "legacy.exe"),
            ("InstallLocation", dir),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), Value::String(v.into())))
        .chain([(
            "UninstallString".into(),
            Value::String(format!(
                "\"{}\"",
                Path::new(dir).join("uninstall.exe").display()
            )),
        )])
        .collect();
        world.registry.keys.insert(
            (scope.into(), detect::uninstall_key(&plan.manifest.product)),
            key,
        );
    }
    world.registry.keys.insert(
        (
            Hive::CurrentUser,
            detect::product_key(&plan.manifest.product),
        ),
        [("".into(), Value::String("/preference/app".into()))].into(),
    );
    let record = InstallRecord {
        product_version: "2.0.0-alpha+abc".into(),
        instance: InstallRecord::instance_id(
            &plan.manifest.product.identifier,
            Scope::CurrentUser,
            Path::new("/preference/app"),
        ),
        main_binary_name: "legacy.exe".into(),
        hashes: [("legacy.exe".into(), [0; 32])].into(),
        installed_paths: vec!["legacy.exe".into()],
        ..plan.record()
    };
    world.fs.seed(
        "/preference/app/install-manifest.json",
        &record.to_json().unwrap(),
    );
    let found = detect::detect(
        &mut world.registry,
        &mut world.fs,
        &plan.manifest.product,
        &mut world.events,
    )
    .into_iter()
    .map(|(_, result)| result.unwrap().unwrap())
    .collect::<Vec<_>>();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].directory, Path::new("/preference/app"));
    assert_eq!(found[0].kind, InstallKind::Recorded(Box::new(record)));
    assert_eq!(found[1].kind, InstallKind::Nsis);
    assert_eq!(found[1].scope, Scope::AllUsers);
    assert_eq!(found[1].main_binary, "legacy.exe");
    world
        .fs
        .seed("/preference/app/install-manifest.json", b"bad record");
    let found = detect::detect(
        &mut world.registry,
        &mut world.fs,
        &plan.manifest.product,
        &mut world.events,
    );
    assert_eq!(
        found[0].1.as_ref().unwrap().as_ref().unwrap().kind,
        InstallKind::known_files(b"bad record")
    );
    assert!(found[1].1.is_ok());
    assert!(world.events.events.iter().any(|e| matches!(
        e,
        Event::Warning {
            plugin: "InstallRecord",
            ..
        }
    )));
}

#[test]
fn wizard_license_viewer_shortcut_and_unwritable_policy() {
    let (_, plan) = World::setup();
    for origin in [Screen::Welcome, Screen::Options] {
        let mut manifest = plan.manifest.clone();
        manifest.has_license = true;
        let mut wizard =
            Wizard::new(Args::default(), None, manifest, defaults(), Workflow::Setup).unwrap();
        wizard.set_language("unknown language".into()).unwrap();
        assert_eq!(wizard.choices().language, "1033");
        if origin == Screen::Options {
            wizard.customize().unwrap();
        }
        wizard.show_license().unwrap();
        assert_eq!(wizard.screen(), Screen::License);
        assert!(wizard.next().is_err());
        wizard.back().unwrap();
        assert_eq!(wizard.screen(), origin);
        if origin == Screen::Welcome {
            wizard.quick_install().unwrap();
        } else {
            wizard.next().unwrap();
        }
        assert_eq!(wizard.screen(), Screen::Progress);
        assert_eq!(
            wizard
                .start(Access {
                    directory_writable: false,
                    elevated: false
                })
                .unwrap(),
            StartAction::DirectoryUnwritable
        );
        assert!(wizard.directory_unwritable());
        assert_eq!(wizard.screen(), Screen::Options);
        wizard.next().unwrap();
        assert_eq!(
            wizard
                .start(Access {
                    directory_writable: true,
                    elevated: false
                })
                .unwrap(),
            StartAction::Run
        );
        wizard.complete(Ok(())).unwrap();
        assert!(wizard.set_option("desktop-shortcut", true).is_err());
        wizard.set_launch_after(false).unwrap();
    }
}

#[test]
fn wizard_maintenance_versions_and_downgrade_policy() {
    for version in ["1.0.0", "2.0.0", "3.0.0"] {
        for allow in [false, true] {
            let (_, mut plan) = World::upgrade();
            plan.existing.as_mut().unwrap().version = version.parse().unwrap();
            plan.manifest.allow_downgrades = allow;
            let mut wizard = Wizard::new(
                Args::default(),
                plan.existing,
                plan.manifest,
                defaults(),
                Workflow::Setup,
            )
            .unwrap();
            if version == "3.0.0" && !allow {
                assert_eq!(wizard.failure(), Some(FailureKind::DowngradeDenied));
                continue;
            }
            wizard.quick_install().unwrap();
            assert_eq!(wizard.screen(), Screen::Maintenance);
            assert_eq!(
                wizard.choose_maintenance(Maintenance::Uninstall).is_ok(),
                version == "2.0.0"
            );
            if version == "2.0.0" {
                wizard.next().unwrap();
                assert_eq!(wizard.screen(), Screen::Uninstall);
                wizard.set_remove_data(true).unwrap();
                wizard.next().unwrap();
                assert_eq!(Plan::from_wizard(&wizard).mode, Mode::Uninstall);
            } else {
                let overwrite = allow || version != "3.0.0";
                assert_eq!(
                    wizard.choose_maintenance(Maintenance::Overwrite).is_ok(),
                    overwrite
                );
                wizard.next().unwrap();
                assert_eq!(wizard.screen(), Screen::Progress);
            }
        }
    }
}

#[test]
fn wizard_automatic_modes_scope_elevation_and_downgrade() {
    for ui in [UiMode::Passive, UiMode::Silent] {
        for scope in Scope::iter() {
            let (_, mut plan) = World::upgrade();
            plan.existing.as_mut().unwrap().scope = scope;
            let mut args = Args {
                ui,
                relaunch: true,
                ..Args::default()
            };
            let mut wizard = Wizard::new(
                args.clone(),
                plan.existing.clone(),
                plan.manifest.clone(),
                defaults(),
                Workflow::Setup,
            )
            .unwrap();
            assert_eq!(
                wizard.screen(),
                if ui == UiMode::Passive {
                    Screen::PassiveProgress
                } else {
                    Screen::Progress
                }
            );
            assert!(wizard.choices().launch_after);
            assert!(wizard.choices().options["desktop-shortcut"].checked);
            assert_eq!(
                wizard
                    .start(Access {
                        directory_writable: true,
                        elevated: false
                    })
                    .unwrap(),
                if scope == Scope::AllUsers {
                    StartAction::Elevate
                } else {
                    StartAction::Run
                }
            );
            if !wizard.is_running() {
                wizard
                    .start(Access {
                        directory_writable: true,
                        elevated: true,
                    })
                    .unwrap();
            }
            assert!(wizard.complete(Ok(())).unwrap());
            args.update = true;
            let wizard = Wizard::new(
                args.clone(),
                plan.existing.clone(),
                plan.manifest.clone(),
                defaults(),
                Workflow::Setup,
            )
            .unwrap();
            assert!(!wizard.choices().options["desktop-shortcut"].checked);
            plan.existing.as_mut().unwrap().version = "3.0.0".parse().unwrap();
            plan.manifest.allow_downgrades = false;
            let wizard = Wizard::new(
                args,
                plan.existing,
                plan.manifest,
                defaults(),
                Workflow::Setup,
            )
            .unwrap();
            assert_eq!(wizard.screen(), Screen::Failed);
            assert_eq!(wizard.failure(), Some(FailureKind::DowngradeDenied));
        }
    }
}

#[test]
fn refused_interactive_downgrade_cannot_bypass_policy() {
    let (_, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().version = "3.0.0".parse().unwrap();
    plan.manifest.allow_downgrades = false;
    let wizard = Wizard::new(
        Args::default(),
        plan.existing,
        plan.manifest,
        defaults(),
        Workflow::Setup,
    )
    .unwrap();
    assert_eq!(wizard.failure(), Some(FailureKind::DowngradeDenied));
    assert_eq!(wizard.screen(), Screen::Failed);
}

#[test]
fn wizard_update_skips_maintenance_and_existing_location_cannot_drift() {
    let (_, plan) = World::upgrade();
    let mut wizard = Wizard::new(
        Args {
            update: true,
            ..Args::default()
        },
        plan.existing.clone(),
        plan.manifest.clone(),
        defaults(),
        Workflow::Setup,
    )
    .unwrap();
    wizard.customize().unwrap();
    assert!(wizard.select_scope(Scope::AllUsers).is_err());
    assert!(wizard.set_install_dir("/elsewhere".into()).is_err());
    wizard.next().unwrap();
    assert_eq!(wizard.screen(), Screen::Progress);
    assert!(
        Wizard::new(
            Args {
                scope: Some(Scope::AllUsers),
                ..Args::default()
            },
            plan.existing,
            plan.manifest,
            defaults(),
            Workflow::Setup
        )
        .is_err()
    );
}

#[test]
fn cancellation_after_files_rolls_back_and_after_commit_is_ignored() {
    for phase in [Phase::AfterFiles, Phase::AfterInstall] {
        let (mut world, plan) = World::upgrade();
        let before = world.fs.snapshot();
        world.events.cancel_phase = Some(phase);
        let result = world.execute(&Engine::new(vec![]), &plan);
        if phase == Phase::AfterFiles {
            assert!(result.is_err());
            assert_eq!(world.fs.snapshot(), before);
        } else {
            result.unwrap();
            assert!(world.fs.bytes("/install/new.exe").is_some());
        }
    }
}

#[test]
fn launch_is_deferred_for_interactive_and_raw_arguments_survive() {
    for ui in UiMode::iter() {
        let (mut world, mut plan) = World::setup();
        plan.args.ui = ui;
        plan.args.app_args = r#""a b" "/x""#.into();
        plan.choices.launch_after = true;
        let engine = Engine::new(vec![]);
        world.execute(&engine, &plan).unwrap();
        if ui == UiMode::Interactive {
            assert!(world.commands.launches.is_empty());
            engine.finish(&plan, &mut world.context());
        }
        assert_eq!(world.commands.launches.len(), 1);
        assert_eq!(world.commands.launches[0].1, plan.args.app_args);
    }
}

#[test]
fn rollback_failure_keeps_recoverable_backups_and_reports_paths() {
    let (mut world, plan) = World::upgrade();
    let tx = apply(&mut world, &plan).unwrap();
    world.fs.fail_at = Some(world.fs.calls.len() + 1);
    let failures = tx.rollback(&mut world.fs, &mut world.events);
    assert!(!failures.is_empty());
    assert!(
        failures
            .iter()
            .any(|failure| failure.path.ends_with("install-manifest.json"))
    );
    assert!(
        world
            .fs
            .bytes("/install/.nyanpasu-txn-0/backup/install-manifest.json")
            .is_some()
    );
    assert!(world.fs.bytes("/install/old.exe").is_some());
    assert_eq!(
        world.fs.bytes("/install/user.txt"),
        Some(b"user data".as_slice())
    );
}

#[test]
fn post_commit_cleanup_failure_does_not_undo_the_new_installation() {
    let (mut world, plan) = World::upgrade();
    let tx = apply(&mut world, &plan).unwrap();
    world.fs.fail_at = Some(world.fs.calls.len() + 1);
    let warnings = tx.commit(&mut world.fs);
    assert_eq!(warnings.len(), 1);
    assert!(world.fs.bytes("/install/new.exe").is_some());
    assert!(world.fs.bytes("/install/install-manifest.json").is_some());
    assert!(world.fs.bytes("/install/old.exe").is_none());
}

#[test]
fn uninstall_faults_restore_files_registry_and_shortcuts() {
    let (mut baseline, mut plan) = World::upgrade();
    plan.mode = Mode::Uninstall;
    plan.update = false;
    baseline.execute(&Engine::new(vec![]), &plan).unwrap();
    let count = baseline
        .fs
        .calls
        .iter()
        .position(|op| *op == "remove_tree")
        .unwrap();
    for fail_at in 1..=count {
        let (mut world, _) = World::upgrade();
        let before = world.fs.snapshot();
        world.fs.fail_at = Some(fail_at);
        assert!(
            world.execute(&Engine::new(vec![]), &plan).is_err(),
            "{fail_at}"
        );
        assert_eq!(world.fs.snapshot(), before, "{fail_at}");
    }
    for fail_at in 1..=2 {
        let (mut world, _) = World::upgrade();
        let before = world.fs.snapshot();
        let registry = world.registry.keys.clone();
        let links = world.shell.links.clone();
        world.shell.fail_at = Some(fail_at);
        assert!(world.execute(&Engine::new(vec![]), &plan).is_err());
        assert_eq!(world.fs.snapshot(), before);
        assert_eq!(world.registry.keys, registry);
        assert_eq!(world.shell.links, links);
    }
}

struct TracePlugin {
    name: &'static str,
    fail: bool,
}
impl Plugin for TracePlugin {
    fn name(&self) -> &'static str {
        self.name
    }
    fn on(&self, phase: Phase, _: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
        cx.events
            .emit(Event::UnknownOption(format!("{}:{phase:?}", self.name)));
        if self.fail {
            Err(Box::new(injected()))
        } else {
            Ok(())
        }
    }
}

#[test]
fn plugin_registration_order_and_first_abort_are_deterministic() {
    let (mut world, plan) = World::setup();
    let engine = Engine::new(vec![
        Box::new(TracePlugin {
            name: "one",
            fail: false,
        }),
        Box::new(TracePlugin {
            name: "two",
            fail: true,
        }),
        Box::new(TracePlugin {
            name: "three",
            fail: false,
        }),
    ]);
    assert!(engine.initialize(&plan, &mut world.context()).is_err());
    let visited: Vec<_> = world
        .events
        .events
        .iter()
        .filter_map(|e| {
            if let Event::UnknownOption(v) = e {
                Some(v.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(visited, ["one:Init", "two:Init"]);
    world.events.events.clear();
    engine.finish(
        &Plan {
            choices: Choices {
                launch_after: true,
                ..plan.choices.clone()
            },
            ..plan
        },
        &mut world.context(),
    );
    let visited: Vec<_> = world
        .events
        .events
        .iter()
        .filter_map(|e| {
            if let Event::UnknownOption(v) = e {
                Some(v.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(visited, ["one:Launch", "two:Launch", "three:Launch"]);
}

#[test]
fn invalid_plans_and_downgrades_fail_before_plugins_or_files() {
    for case in 0..4 {
        let (mut world, mut plan) = World::upgrade();
        match case {
            0 => {
                plan.existing.as_mut().unwrap().version = "3.0.0".parse().unwrap();
                plan.manifest.allow_downgrades = false;
            }
            1 => plan.manifest.files.retain(|f| f.path != "uninstall.exe"),
            2 => plan.manifest.files[0].path = "../escape".into(),
            3 => plan.choices.scope = Scope::AllUsers,
            _ => unreachable!(),
        }
        assert!(
            world
                .execute(&Engine::new(plugins::builtins()), &plan)
                .is_err()
        );
        assert!(world.fs.calls.is_empty());
        assert!(world.processes.calls.is_empty());
        assert!(world.events.events.is_empty());
    }
}

#[test]
fn process_death_at_every_file_move_recovers_before_the_next_run() {
    let (mut baseline, plan) = World::upgrade();
    let tx = apply(&mut baseline, &plan).unwrap();
    let calls = baseline.fs.calls.clone();
    drop(tx);
    for (index, operation) in calls.iter().enumerate().filter(|(_, op)| **op == "rename") {
        let (mut world, plan) = World::upgrade();
        let before = world.fs.files.clone();
        world.fs.die_at = Some(index + 1);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply(&mut world, &plan)))
                .is_err(),
            "{operation}"
        );
        transaction::recover_stale(&mut world.fs, &plan.choices.directory, &mut world.events)
            .unwrap();
        assert_eq!(world.fs.files, before, "crash at {index}");
        world.execute(&Engine::new(vec![]), &plan).unwrap();
    }
}

#[test]
fn committed_locked_backup_never_blocks_a_later_transaction() {
    let (mut world, mut plan) = World::upgrade();
    let tx = apply(&mut world, &plan).unwrap();
    tx.mark_committed(&mut world.fs).unwrap();
    world.fs.locked_tree = Some("/install/.nyanpasu-txn-0/backup/old.exe".into());
    assert!(!tx.commit(&mut world.fs).is_empty());
    let spec = UninstallSpec::try_from(
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap(),
    )
    .unwrap();
    plan.existing = Some(spec.existing(plan.choices.directory.clone()));
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    assert!(world.fs.bytes("/install/new.exe").is_some());
    assert!(world.events.events.iter().any(|e| matches!(
        e,
        Event::Warning {
            plugin: "StaleTransactionCleanup",
            ..
        }
    )));
    world.fs.locked_tree = None;
    transaction::recover_stale(&mut world.fs, &plan.choices.directory, &mut world.events).unwrap();
    assert!(world.fs.bytes("/install/new.exe").is_some());
}

#[test]
fn bare_uninstaller_uses_only_record_identity_and_options() {
    let (mut world, mut plan) = World::upgrade();
    plan.manifest.plugins.service = Some(ServiceOptions {
        name: "nyanpasu-installer-test-service".into(),
        path: "{ProgramData}/b2/service.exe".into(),
        data_dir: "{ProgramData}/b2".into(),
    });
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    let record =
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap();
    let spec = UninstallSpec::try_from(record).unwrap();
    let removal = Plan::for_uninstall(&spec, Args::default(), plan.choices.clone());
    assert!(removal.manifest.files.is_empty());
    assert_eq!(removal.manifest.product, plan.manifest.product);
    assert_eq!(
        removal.manifest.plugins.installer_options(),
        plan.manifest.plugins.installer_options()
    );
    world.payload.fail = true;
    world
        .execute(&Engine::new(plugins::builtins()), &removal)
        .unwrap();
    assert_eq!(world.fs.files.len(), 1);
    assert!(world.fs.bytes("/install/user.txt").is_some());
}

#[test]
fn malformed_scope_does_not_hide_other_scope_and_upgrade_is_not_update_mode() {
    let (mut world, plan) = World::setup();
    world.registry.keys.insert(
        (
            Hive::CurrentUser,
            detect::uninstall_key(&plan.manifest.product),
        ),
        Key::new(),
    );
    let results = detect::detect(
        &mut world.registry,
        &mut world.fs,
        &plan.manifest.product,
        &mut world.events,
    );
    assert!(results[0].1.is_err());
    assert!(results[1].1.as_ref().unwrap().is_none());
    let (_, plan) = World::upgrade();
    let wizard = Wizard::new(
        Args::default(),
        plan.existing.clone(),
        plan.manifest.clone(),
        defaults(),
        Workflow::Setup,
    )
    .unwrap();
    assert!(!Plan::from_wizard(&wizard).update);
    let mut plan = plan;
    plan.choices.directory = "/INSTALL".into();
    world.seed_inventory(&plan);
    world.execute(&Engine::new(vec![]), &plan).unwrap();
}

#[test]
fn format_interop_streams_auxiliaries_and_maps_policy_without_payload_duplication() {
    use nyanpasu_installer_core::payload::{Auxiliary, AuxiliaryReader, StreamPayload};
    use nyanpasu_installer_format::{self as format, EntryKind, PayloadReader};
    let (mut world, mut plan) = World::setup();
    let contents = [
        b"license text".as_slice(),
        b"bootstrapper",
        b"new executable",
        b"new resource",
    ];
    // The setup writes the uninstaller from its own head, not from the stream.
    let stub = b"new stub";
    let mut wire = format::InstallManifest {
        format_version: format::placeholder::FORMAT_VERSION,
        product_name: plan.manifest.product.name.clone(),
        version: plan.manifest.product.version.to_string(),
        identifier: plan.manifest.product.identifier.clone(),
        manufacturer: plan.manifest.product.manufacturer.clone(),
        main_binary_name: plan.manifest.product.main_binary.clone(),
        install_mode: format::InstallMode::PerMachine,
        allow_downgrades: true,
        vc_runtime: None,
        vc_redist: None,
        webview2: format::WebView2Mode::Embed,
        installer: plan.manifest.plugins.installer_options(),
        entries: vec![],
        uninstaller: Some(format::uninstaller::Uninstaller {
            len: stub.len() as u64,
            sha256: Sha256::digest(stub).into(),
            checksum: 0,
            certificate_table: [0, 0],
        }),
    };
    for ((name, kind), bytes) in [
        ("license.txt", EntryKind::License),
        ("bootstrapper.exe", EntryKind::WebView2Bootstrapper),
        ("new.exe", EntryKind::InstalledFile),
        ("resources/item.dat", EntryKind::InstalledFile),
    ]
    .into_iter()
    .zip(contents)
    {
        wire.entries.push(format::Entry {
            path: name.into(),
            kind,
            len: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        });
    }
    let mut index = 0;
    let bytes = format::write_payload(Vec::new(), &wire, |_| {
        let bytes = contents[index];
        index += 1;
        Ok(std::io::Cursor::new(bytes))
    })
    .unwrap();
    let mut auxiliary =
        AuxiliaryReader(|| PayloadReader::new(bytes.as_slice()).map_err(io::Error::other));
    assert_eq!(
        auxiliary
            .read(EntryKind::WebView2Bootstrapper)
            .unwrap()
            .unwrap(),
        b"bootstrapper"
    );
    assert_eq!(
        auxiliary.read(EntryKind::License).unwrap().unwrap(),
        b"license text"
    );
    plan.manifest = Manifest::try_from(&wire).unwrap();
    plan.choices.scope = Scope::AllUsers;
    assert_eq!(plan.manifest.install_mode, InstallMode::AllUsers);
    assert!(plan.manifest.has_license);
    assert_eq!(plan.manifest.files.len(), 3);
    let mut payload = StreamPayload::new(PayloadReader::new(bytes.as_slice()).unwrap())
        .with_uninstaller(move |output| output.write_all(stub));
    Engine::new(plugins::builtins())
        .execute(&plan, &mut world.context(), &mut payload)
        .unwrap();
    assert_eq!(world.webview.installs, [WebViewMode::Embed]);
    assert!(payload.finish().is_err()); // the format reader's consuming finish was used
    assert_eq!(world.fs.bytes("/install/uninstall.exe").unwrap(), stub);
    let record =
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap();
    assert_eq!(record.scope, Scope::AllUsers);
    assert_eq!(record.installer, wire.installer);
    assert_eq!(record.identifier, wire.identifier);
    assert_eq!(record.product_name, wire.product_name);
}

#[test]
fn corrupt_record_uninstall_first_never_runs_the_bare_stub_as_legacy_nsis() {
    let (mut world, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().kind = InstallKind::known_files(b"bad record");
    world.seed_inventory(&plan);
    plan.update = false;
    plan.choices.maintenance = Maintenance::UninstallFirst;
    world
        .execute(&Engine::new(plugins::builtins()), &plan)
        .unwrap();
    assert!(world.commands.legacy.is_empty());
    assert!(world.fs.bytes("/install/new.exe").is_some());
}

mod sessions {
    use super::*;
    use nyanpasu_installer_core::session::{
        self, Clock, Elevation, Environment, InstallerClient, Log, LogLine, Ports, Session,
        Snapshot,
    };
    use std::sync::{Arc, Mutex, mpsc};
    #[derive(Clone)]
    struct SharedFs(Arc<Mutex<MemoryFs>>);
    struct SharedWriter {
        fs: SharedFs,
        path: String,
    }
    impl Write for SharedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.fs
                .0
                .lock()
                .unwrap()
                .files
                .get_mut(&self.path)
                .unwrap()
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Fs for SharedFs {
        fn lock_install(&mut self, _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn unlock_install(&mut self) {}
        fn children(&mut self, p: &Path) -> io::Result<Vec<PathBuf>> {
            self.0.lock().unwrap().children(p)
        }
        fn work_dir(&mut self, p: &Path) -> io::Result<PathBuf> {
            self.0.lock().unwrap().work_dir(p)
        }
        fn normalize(&mut self, p: &Path) -> io::Result<PathBuf> {
            self.0.lock().unwrap().normalize(p)
        }
        fn exists(&mut self, p: &Path) -> io::Result<bool> {
            self.0.lock().unwrap().exists(p)
        }
        fn read_file(&mut self, p: &Path) -> io::Result<Option<Vec<u8>>> {
            self.0.lock().unwrap().read_file(p)
        }
        fn validate_path(&mut self, r: &Path, p: &str) -> io::Result<()> {
            self.0.lock().unwrap().validate_path(r, p)
        }
        fn create_dir(&mut self, p: &Path) -> io::Result<()> {
            self.0.lock().unwrap().create_dir(p)
        }
        fn create_file(&mut self, p: &Path) -> io::Result<Box<dyn Write + '_>> {
            self.0.lock().unwrap().files.insert(path_key(p), vec![]);
            Ok(Box::new(SharedWriter {
                fs: self.clone(),
                path: path_key(p),
            }))
        }
        fn write_file(&mut self, p: &Path, r: &mut dyn Read) -> io::Result<()> {
            self.0.lock().unwrap().write_file(p, r)
        }
        fn rename(&mut self, a: &Path, b: &Path) -> io::Result<()> {
            self.0.lock().unwrap().rename(a, b)
        }
        fn remove_file(&mut self, p: &Path) -> io::Result<()> {
            self.0.lock().unwrap().remove_file(p)
        }
        fn remove_empty_dir(&mut self, p: &Path) -> io::Result<()> {
            self.0.lock().unwrap().remove_empty_dir(p)
        }
        fn remove_tree(&mut self, p: &Path) -> io::Result<()> {
            self.0.lock().unwrap().remove_tree(p)
        }
    }
    struct FakeEnvironment {
        writable: bool,
    }
    impl Environment for FakeEnvironment {
        fn access(&mut self, _: &Path) -> io::Result<Access> {
            Ok(Access {
                directory_writable: self.writable,
                elevated: false,
            })
        }
        fn normalize(&mut self, p: &Path) -> io::Result<PathBuf> {
            Ok(path_key(p).into())
        }
    }
    struct FakeElevation(Arc<Mutex<Vec<String>>>);
    impl Elevation for FakeElevation {
        fn relaunch(&mut self, raw: &str) -> io::Result<i32> {
            self.0.lock().unwrap().push(raw.into());
            Ok(17)
        }
    }
    struct MemoryLog(Arc<Mutex<Vec<LogLine>>>);
    impl Log for MemoryLog {
        fn open(&mut self, product: &str) -> io::Result<PathBuf> {
            Ok(format!("/temp/{product}-installer.log").into())
        }
        fn append(&mut self, line: &LogLine) -> io::Result<()> {
            self.0.lock().unwrap().push(line.clone());
            Ok(())
        }
    }
    struct FrozenClock;
    impl Clock for FrozenClock {
        fn now(&self) -> Duration {
            Duration::ZERO
        }
    }
    struct Harness {
        client: InstallerClient,
        updates: mpsc::Receiver<Snapshot>,
        fs: Arc<Mutex<MemoryFs>>,
        elevation: Arc<Mutex<Vec<String>>>,
        log: Arc<Mutex<Vec<LogLine>>>,
    }
    impl Harness {
        fn spawn(world: World, plan: Plan, engine: Engine, writable: bool) -> Self {
            let fs = Arc::new(Mutex::new(world.fs));
            let elevation = Arc::new(Mutex::new(vec![]));
            let log = Arc::new(Mutex::new(vec![]));
            let workflow = if plan.mode == Mode::Uninstall {
                Workflow::Uninstall
            } else {
                Workflow::Setup
            };
            let args = Args {
                directory: Some(plan.choices.directory.clone()),
                scope: Some(plan.choices.scope),
                ..plan.args
            };
            let wizard =
                Wizard::new(args, plan.existing, plan.manifest, defaults(), workflow).unwrap();
            let ports = Ports {
                initial_events: world.events.events,
                fs: Box::new(SharedFs(fs.clone())),
                registry: Box::new(world.registry),
                shell: Box::new(world.shell),
                processes: Box::new(world.processes),
                commands: Box::new(world.commands),
                folders: Box::new(world.folders),
                webview: Box::new(world.webview),
                vc_runtime: Box::new(world.vc_runtime),
                payload: Box::new(world.payload),
                elevation: Box::new(FakeElevation(elevation.clone())),
                license_text: None,
            };
            let client = Session::spawn(
                wizard,
                ports,
                engine,
                Box::new(FakeEnvironment { writable }),
                Box::new(MemoryLog(log.clone())),
                Box::new(FrozenClock),
            )
            .unwrap();
            let updates = client.subscribe();
            Self {
                client,
                updates,
                fs,
                elevation,
                log,
            }
        }
        fn until(&self, mut predicate: impl FnMut(&Snapshot) -> bool) -> Snapshot {
            let mut revision = 0;
            loop {
                let s = self
                    .updates
                    .recv_timeout(Duration::from_secs(5))
                    .expect("session stalled");
                assert!(s.revision >= revision);
                revision = s.revision;
                if predicate(&s) {
                    return s;
                }
            }
        }
        fn start(&self) {
            self.until(|s| s.ready && !s.busy);
            match self.client.snapshot().screen {
                Screen::Welcome => self.client.quick_install().unwrap(),
                Screen::Uninstall => self.client.next().unwrap(),
                _ => {}
            }
            if self.client.snapshot().screen == Screen::Maintenance {
                self.client.next().unwrap();
            }
            self.client.start().unwrap();
        }
    }
    #[test]
    fn dependency_step_composition_matches_the_plan() {
        use nyanpasu_installer_core::{DependencyKind, StepKind};
        for (update, vc, web, uninstall) in [
            (false, true, true, false),
            (true, true, true, false),
            (false, true, false, false),
            (false, false, false, false),
            (false, true, true, true),
        ] {
            let (mut world, mut plan) = if uninstall {
                World::upgrade()
            } else {
                vc_world()
            };
            world.webview.installed = update;
            plan.args.update = update;
            if update {
                plan.existing = World::upgrade().1.existing;
                world.seed_inventory(&plan);
                if let InstallKind::Recorded(record) = &mut plan.existing.as_mut().unwrap().kind {
                    record.fixed_webview = Some(!web);
                    world.seed_inventory(&plan);
                }
            }
            plan.update = update;
            plan.manifest.plugins.webview = if web {
                WebViewMode::Embed
            } else {
                WebViewMode::Fixed
            };
            if !vc {
                plan.manifest.plugins.vc_runtime = None;
            }
            if uninstall {
                plan.mode = Mode::Uninstall;
            }
            let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
            h.start();
            let done = h.until(|s| s.exit_code.is_some());
            assert_eq!(done.exit_code, Some(0));
            let expected = usize::from(vc && !uninstall) + usize::from(web && !uninstall);
            assert_eq!(done.dependencies.len(), expected);
            assert_eq!(
                done.steps.iter().any(|s| s.kind == StepKind::Dependencies),
                expected > 0
            );
            if expected > 0 {
                assert_eq!(done.steps[0].kind, StepKind::Dependencies);
            }
            assert_eq!(
                done.dependencies
                    .iter()
                    .any(|d| d.kind == DependencyKind::WebView2),
                web && !uninstall
            );
        }
    }
    #[test]
    fn interactive_downgrade_stays_on_the_failure_page() {
        let (world, mut plan) = World::upgrade();
        plan.manifest.allow_downgrades = false;
        plan.existing.as_mut().unwrap().version = "3.0.0".parse().unwrap();
        let h = Harness::spawn(world, plan, Engine::new(vec![]), true);
        let snapshot = h.until(|s| s.ready && s.exit_code.is_some());
        assert_eq!(snapshot.screen, Screen::Failed);
        assert_eq!(snapshot.failure.unwrap().kind, FailureKind::DowngradeDenied);
        assert!(!snapshot.should_close);
        assert!(snapshot.can_close);
    }
    struct DependencyScript;
    impl Plugin for DependencyScript {
        fn name(&self) -> &'static str {
            "DependencyScript"
        }
        fn on(&self, phase: Phase, _: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError> {
            use nyanpasu_installer_core::{DependencyKind, DependencyState};
            if phase != Phase::BeforeInstall {
                return Ok(());
            }
            for name in ["first.exe", "second.exe"] {
                cx.events.emit(Event::Progress {
                    step: nyanpasu_installer_core::StepKind::StopApps,
                    done: 0,
                    total: 0,
                    detail: Detail::WaitingForApp { name: name.into() },
                });
                cx.events.emit(Event::SystemTask {
                    task: "checkpoint".into(),
                    outcome: "waiting".into(),
                });
            }
            cx.events.emit(Event::DownloadStarted {
                kind: DependencyKind::VcRuntime,
            });
            for state in [
                DependencyState::Checking,
                DependencyState::Downloading {
                    done: 1,
                    total: Some(10),
                },
                DependencyState::Downloading {
                    done: 2,
                    total: Some(10),
                },
                DependencyState::Downloading {
                    done: 10,
                    total: Some(10),
                },
            ] {
                cx.events.emit(Event::Dependency {
                    kind: DependencyKind::VcRuntime,
                    state,
                });
                // Structural diagnostics flush progress even under a frozen clock.
                cx.events.emit(Event::SystemTask {
                    task: "checkpoint".into(),
                    outcome: "observed".into(),
                });
            }
            cx.events.emit(Event::Downloaded {
                kind: DependencyKind::VcRuntime,
                len: 10,
            });
            for state in [
                DependencyState::Verifying,
                DependencyState::Installing,
                DependencyState::Installed {
                    version: Some("14.51.36247".into()),
                },
            ] {
                cx.events.emit(Event::Dependency {
                    kind: DependencyKind::VcRuntime,
                    state,
                });
            }
            cx.events.emit(Event::FileStarted {
                file: "script-only.bin".into(),
                len: 100,
            });
            for done in [10, 50, 100] {
                cx.events.emit(Event::Progress {
                    step: nyanpasu_installer_core::StepKind::CopyFiles,
                    done,
                    total: 100,
                    detail: Detail::Copying {
                        file: "script-only.bin".into(),
                        done,
                        len: 100,
                        index: 1,
                        total: 1,
                    },
                });
                if done < 100 {
                    cx.events.emit(Event::SystemTask {
                        task: "checkpoint".into(),
                        outcome: "observed".into(),
                    });
                }
            }
            cx.events.emit(Event::FileExtracted {
                file: "script-only.bin".into(),
                len: 100,
            });
            Ok(())
        }
    }
    #[test]
    fn live_progress_is_replaced_and_finals_survive_coalescing_without_disk_ticks() {
        use nyanpasu_installer_core::{DependencyState, StepKind, StepState};
        let (world, plan) = vc_world();
        let installed = plan.manifest.files.clone();
        let h = Harness::spawn(
            world,
            plan,
            Engine::new(vec![Box::new(DependencyScript)]),
            true,
        );
        h.start();
        let mut live_ticks = vec![];
        let mut extraction_ticks = vec![];
        let mut waiting = vec![];
        let done = h.until(|s| {
            for line in &s.log_lines {
                if let LogLine::Event(Event::Progress {
                    detail: Detail::WaitingForApp { name },
                    ..
                }) = line
                {
                    waiting.push(name.clone());
                }
            }
            let live: Vec<_> = s
                .log_lines
                .iter()
                .filter_map(|l| match l {
                    LogLine::Event(Event::Dependency {
                        state: DependencyState::Downloading { done, .. },
                        ..
                    }) => Some(*done),
                    _ => None,
                })
                .collect();
            let extracting: Vec<_> = s
                .log_lines
                .iter()
                .filter_map(|line| match line {
                    LogLine::Event(Event::Progress {
                        detail: Detail::Copying { done, .. },
                        ..
                    }) => Some(*done),
                    _ => None,
                })
                .collect();
            assert!(
                s.log_lines
                    .iter()
                    .filter(|line| matches!(
                        line,
                        LogLine::Event(
                            Event::FileStarted { .. }
                                | Event::DownloadStarted { .. }
                                | Event::Progress {
                                    detail: Detail::Copying { .. } | Detail::WaitingForApp { .. },
                                    ..
                                }
                                | Event::Dependency {
                                    state: DependencyState::Downloading { .. },
                                    ..
                                }
                        )
                    ))
                    .count()
                    <= 1
            );
            assert!(live.len() + extracting.len() <= 1);
            extraction_ticks.extend(extracting);
            if let Some(done) = live.first() {
                live_ticks.push(*done);
                assert_eq!(s.steps[0].state, StepState::Running);
            }
            if s.dependencies
                .first()
                .is_some_and(|d| matches!(d.state, DependencyState::Installed { .. }))
            {
                assert_eq!(
                    s.steps
                        .iter()
                        .find(|s| s.kind == StepKind::Dependencies)
                        .unwrap()
                        .state,
                    StepState::Complete
                );
            }
            s.exit_code.is_some()
        });
        assert!(waiting.contains(&"first.exe".into()) && waiting.contains(&"second.exe".into()));
        assert!(!done.log_lines.iter().any(|line| matches!(
            line,
            LogLine::Event(Event::FileStarted { .. } | Event::DownloadStarted { .. })
        )));
        assert!(live_ticks.contains(&1) && live_ticks.contains(&2) && live_ticks.contains(&10));
        assert!(extraction_ticks.contains(&10) && extraction_ticks.contains(&50));
        assert!(!extraction_ticks.contains(&100)); // Final tick is never published with the frozen clock.
        assert!(!done.log_lines.iter().any(|l| matches!(
            l,
            LogLine::Event(
                Event::Progress { .. }
                    | Event::Dependency {
                        state: DependencyState::Downloading { .. },
                        ..
                    }
            )
        )));
        let disk = h.log.lock().unwrap();
        assert!(!disk.iter().any(|l| matches!(
            l,
            LogLine::Event(
                Event::Progress { .. }
                    | Event::Dependency {
                        state: DependencyState::Downloading { .. },
                        ..
                    }
            )
        )));
        assert_eq!(
            disk.iter()
                .filter(|l| matches!(l, LogLine::Event(Event::Downloaded { len: 10, .. })))
                .count(),
            1
        );
        let starts: Vec<_> = disk
            .iter()
            .filter_map(|line| match line {
                LogLine::Event(Event::StepStarted { step }) => Some(*step),
                _ => None,
            })
            .collect();
        assert_eq!(
            starts
                .iter()
                .filter(|step| **step == StepKind::Dependencies)
                .count(),
            1
        );
        assert!(starts.windows(2).all(|pair| pair[0] != pair[1]));
        for step in [
            StepKind::StopApps,
            StepKind::CopyFiles,
            StepKind::Register,
            StepKind::Shortcuts,
        ] {
            assert!(starts.contains(&step));
        }
        for spec in installed {
            assert_eq!(
                disk.iter()
                    .filter(|l| **l
                        == LogLine::Event(Event::FileExtracted {
                            file: spec.path.clone(),
                            len: spec.len
                        }))
                    .count(),
                1
            );
            assert_eq!(
                disk.iter()
                    .filter(|l| **l
                        == LogLine::Event(Event::FileStarted {
                            file: spec.path.clone(),
                            len: spec.len
                        }))
                    .count(),
                1
            );
        }
    }
    #[test]
    fn dependency_failure_continue_and_abort_update_parent_state() {
        use nyanpasu_installer_core::{DependencyState, StepState};
        for (ui, cancel) in [
            (UiMode::Interactive, false),
            (UiMode::Interactive, true),
            (UiMode::Passive, false),
            (UiMode::Silent, false),
        ] {
            let (mut world, mut plan) = vc_world();
            plan.args.ui = ui;
            world.vc_runtime.fail_verify = true;
            let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
            h.start();
            if ui == UiMode::Interactive {
                let prompt = h.until(|s| s.pending_prompt.is_some());
                assert_eq!(prompt.dependencies[0].state, DependencyState::Failed);
                assert_eq!(prompt.steps[0].state, StepState::Failed);
                h.client
                    .answer(
                        prompt.pending_prompt.unwrap().id,
                        if cancel {
                            Answer::Cancel
                        } else {
                            Answer::Continue
                        },
                    )
                    .unwrap();
            }
            if !cancel {
                let continued = h.until(|s| s.dependencies[0].state == DependencyState::Continued);
                assert_eq!(continued.steps[0].state, StepState::Complete);
                assert!(continued.exit_code.is_none());
            }
            let done = h.until(|s| s.exit_code.is_some());
            assert_eq!(
                done.dependencies[0].state,
                if cancel {
                    DependencyState::Failed
                } else {
                    DependencyState::Continued
                }
            );
            assert_eq!(
                done.steps[0].state,
                if cancel {
                    StepState::Failed
                } else {
                    StepState::Complete
                }
            );
            assert_eq!(done.exit_code, Some(i32::from(cancel)));
        }
    }
    #[test]
    fn aborting_dependency_fails_parent_even_with_a_pending_sibling() {
        use nyanpasu_installer_core::{DependencyKind, DependencyState, StepState};
        let (mut world, mut plan) = vc_world();
        plan.manifest.plugins.webview = WebViewMode::Embed;
        world.webview.fail = true;
        let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
        h.start();
        let failed = h.until(|s| {
            s.dependencies
                .iter()
                .any(|d| d.state == DependencyState::Failed)
        });
        assert_eq!(failed.steps[0].state, StepState::Failed);
        assert_eq!(
            failed
                .dependencies
                .iter()
                .find(|d| d.kind == DependencyKind::VcRuntime)
                .unwrap()
                .state,
            DependencyState::Pending
        );
        assert_eq!(h.until(|s| s.exit_code.is_some()).exit_code, Some(1));
    }
    #[test]
    fn runtime_reboot_survives_into_finished_snapshot_and_log() {
        let (mut world, plan) = vc_world();
        world.commands.exit = 3010;
        let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
        h.start();
        let done = h.until(|s| s.exit_code.is_some());
        assert_eq!(done.screen, Screen::Finished);
        assert_eq!(done.exit_code, Some(0));
        assert!(done.reboot_required);
        assert!(
            done.steps
                .iter()
                .any(|s| s.kind == nyanpasu_installer_core::StepKind::Dependencies)
        );
        assert!(
            h.log
                .lock()
                .unwrap()
                .contains(&LogLine::Event(Event::RebootRequired))
        );
    }
    #[test]
    fn install_and_finish_publish_complete_revisioned_snapshots_and_log() {
        let (world, plan) = World::setup();
        let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
        h.start();
        let done = h.until(|s| s.exit_code.is_some());
        assert_eq!(done.screen, Screen::Finished);
        assert_eq!(done.progress, 1.0);
        assert!(done.can_finish);
        assert!(!done.can_cancel);
        assert!(
            done.steps
                .iter()
                .all(|s| s.state == session::StepState::Complete)
        );
        assert!(h.fs.lock().unwrap().bytes("/install/new.exe").is_some());
        assert!(
            h.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| matches!(l, LogLine::Completed { exit_code: 0 }))
        );
        assert!(
            h.client
                .set_option("desktop-shortcut".into(), false)
                .is_err()
        );
        h.client.set_launch_after(false).unwrap();
        h.client.finish().unwrap();
        h.until(|s| s.should_close);
    }
    #[test]
    fn update_prompt_blocks_worker_until_matching_answer() {
        let (mut world, mut plan) = World::upgrade();
        plan.args.update = true;
        world.processes.running.push("test-core.exe".into());
        let before = world.fs.files.clone();
        let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
        h.start();
        let prompt = h.until(|s| s.pending_prompt.is_some());
        assert!(prompt.location_locked);
        assert_eq!(prompt.relation, Some(detect::VersionRelation::Upgrade));
        assert_eq!(h.fs.lock().unwrap().files, before);
        let id = prompt.pending_prompt.unwrap().id;
        assert!(h.client.answer(id + 1, Answer::Terminate).is_err());
        h.client.answer(id, Answer::Terminate).unwrap();
        let done = h.until(|s| s.exit_code.is_some());
        assert_eq!(done.exit_code, Some(0));
    }
    #[test]
    fn failure_rolls_back_before_failed_snapshot() {
        let (world, plan) = World::upgrade();
        let before = world.fs.snapshot();
        let h = Harness::spawn(
            world,
            plan,
            Engine::new(vec![Box::new(FailPhase(Phase::AfterFiles))]),
            true,
        );
        h.start();
        let done = h.until(|s| s.exit_code.is_some());
        assert_eq!(done.screen, Screen::Failed);
        assert_eq!(done.failure.unwrap().kind, FailureKind::Installation);
        let rollback = LogLine::Event(Event::StepStarted {
            step: nyanpasu_installer_core::StepKind::Rollback,
        });
        assert_eq!(
            done.log_lines
                .iter()
                .filter(|line| **line == rollback)
                .count(),
            1
        );
        assert_eq!(
            h.log
                .lock()
                .unwrap()
                .iter()
                .filter(|line| **line == rollback)
                .count(),
            1
        );
        assert_eq!(h.fs.lock().unwrap().snapshot(), before);
    }
    #[test]
    fn uninstall_and_silent_runner_work_without_a_payload() {
        let (mut world, plan) = World::upgrade();
        world.execute(&Engine::new(vec![]), &plan).unwrap();
        let record =
            InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
                .unwrap();
        let spec = UninstallSpec::try_from(record).unwrap();
        let plan = Plan::for_uninstall(
            &spec,
            Args {
                ui: UiMode::Silent,
                ..Args::default()
            },
            plan.choices,
        );
        world.payload.fail = true;
        let h = Harness::spawn(world, plan, Engine::new(plugins::builtins()), true);
        assert_eq!(session::run_headless(&h.client), 0);
        let remove = LogLine::Event(Event::StepStarted {
            step: nyanpasu_installer_core::StepKind::RemoveFiles,
        });
        assert_eq!(
            h.client
                .snapshot()
                .log_lines
                .iter()
                .filter(|line| **line == remove)
                .count(),
            1
        );
        assert_eq!(
            h.log
                .lock()
                .unwrap()
                .iter()
                .filter(|line| **line == remove)
                .count(),
            1
        );
        assert_eq!(h.fs.lock().unwrap().files.len(), 1);
        assert!(h.fs.lock().unwrap().bytes("/install/user.txt").is_some());
    }
    #[test]
    fn only_all_users_elevates_and_forwards_exit_code() {
        for scope in Scope::iter() {
            let (world, mut plan) = World::setup();
            plan.choices.scope = scope;
            let h = Harness::spawn(world, plan, Engine::new(vec![]), false);
            h.start();
            if scope == Scope::AllUsers {
                let elevating = h.until(|s| s.elevating);
                assert!(elevating.busy);
                assert!(!elevating.can_close);
                assert!(!elevating.can_cancel);
                let done = h.until(|s| s.exit_code.is_some());
                assert!(!done.elevating);
                assert_eq!(done.exit_code, Some(17));
                assert!(done.should_close);
                let command = h.elevation.lock().unwrap()[0].clone();
                assert_eq!(
                    Args::parse(&command).unwrap().elevated.unwrap().scope,
                    scope
                );
            } else {
                let snapshot = h.client.snapshot();
                assert!(snapshot.directory_unwritable);
                assert_eq!(snapshot.screen, Screen::Options);
                assert!(h.elevation.lock().unwrap().is_empty());
            }
            assert!(h.fs.lock().unwrap().files.is_empty());
        }
    }
    #[test]
    fn stale_transaction_recovers_during_init_before_frontend_is_ready() {
        let (mut world, plan) = World::upgrade();
        let before = world.fs.files.clone();
        let tx = apply(&mut world, &plan).unwrap();
        drop(tx); // process dies after placement
        let h = Harness::spawn(world, plan, Engine::new(vec![]), true);
        h.until(|s| s.ready);
        assert_eq!(h.fs.lock().unwrap().files, before);
        h.client.quick_install().unwrap();
        h.client.next().unwrap();
        h.client.start().unwrap();
        assert_eq!(h.until(|s| s.exit_code.is_some()).exit_code, Some(0));
    }
    #[test]
    fn silent_unwritable_user_directory_fails_without_elevation() {
        let (world, mut plan) = World::setup();
        plan.args.ui = UiMode::Silent;
        let h = Harness::spawn(world, plan, Engine::new(vec![]), false);
        assert_eq!(session::run_headless(&h.client), 1);
        assert_eq!(
            h.client.snapshot().failure.unwrap().kind,
            FailureKind::DirectoryUnwritable
        );
        assert!(h.elevation.lock().unwrap().is_empty());
    }

    struct PauseAfterFiles {
        reached: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<()>>,
    }
    impl Plugin for PauseAfterFiles {
        fn name(&self) -> &'static str {
            "PauseAfterFiles"
        }
        fn on(&self, phase: Phase, _: &Plan, _: &mut Context<'_>) -> Result<(), PluginError> {
            if phase == Phase::AfterFiles {
                self.reached.send(()).unwrap();
                self.resume.lock().unwrap().recv().unwrap();
            }
            Ok(())
        }
    }
    #[test]
    fn cancellation_before_commit_rolls_back_on_the_worker() {
        let (world, plan) = World::upgrade();
        let before = world.fs.snapshot();
        let (reached_tx, reached_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let h = Harness::spawn(
            world,
            plan,
            Engine::new(vec![Box::new(PauseAfterFiles {
                reached: reached_tx,
                resume: Mutex::new(resume_rx),
            })]),
            true,
        );
        h.start();
        reached_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        h.client.cancel().unwrap();
        resume_tx.send(()).unwrap();
        let done = h.until(|s| s.exit_code.is_some());
        assert_eq!(done.failure.unwrap().kind, FailureKind::Cancelled);
        assert_eq!(h.fs.lock().unwrap().snapshot(), before);
    }
}

#[test]
fn user_integrations_check_ownership_in_the_user_broker() {
    let (mut world, mut plan) = World::setup();
    plan.manifest.plugins.protocols = vec!["test-protocol".into()];
    plan.mode = Mode::Uninstall;
    plan.existing = World::upgrade().1.existing;
    world.seed_inventory(&plan);
    world.fs.seed("/install/uninstall.exe", b"test stub");
    world
        .execute(
            &Engine::new(vec![Box::new(
                plugins::remove_integrations::RemoveIntegrations,
            )]),
            &plan,
        )
        .unwrap();
    let (tasks, context) = &world.commands.tasks[1];
    assert_eq!(*context, TaskContext::User);
    assert!(
        matches!(&tasks[0],Task::RemoveProtocol{hive:Hive::CurrentUser,key,..} if key==r"Software\Classes\test-protocol")
    );
}
#[derive(Default)]
struct FakeVcRuntime {
    fail_obtain: bool,
    fail_verify: bool,
    obtained: usize,
    verified: usize,
}
impl nyanpasu_installer_core::vc_runtime::Runtime for FakeVcRuntime {
    fn obtain(
        &mut self,
        _: nyanpasu_installer_format::vc_runtime::VcRedistMode,
        _: nyanpasu_installer_format::vc_runtime::Architecture,
        _: &mut dyn Events,
    ) -> io::Result<PathBuf> {
        self.obtained += 1;
        if self.fail_obtain {
            return Err(io::Error::other("download failed"));
        }
        Ok("/temp/vc_redist.exe".into())
    }
    fn verify(&mut self, _: &Path) -> io::Result<()> {
        self.verified += 1;
        if self.fail_verify {
            return Err(io::Error::other("bad signature"));
        }
        Ok(())
    }
}

fn vc_key(minor: u32) -> Key {
    [
        ("Installed", 1),
        ("Major", 14),
        ("Minor", minor),
        ("Bld", 36231),
        ("Rbld", 0),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), Value::Dword(v)))
    .collect()
}
fn vc_world() -> (World, Plan) {
    use nyanpasu_installer_format::vc_runtime::*;
    let (mut world, mut plan) = World::setup();
    plan.manifest.plugins.vc_runtime = Some((
        VcRuntimeRequirement {
            minimum: "14.51".parse().unwrap(),
            architecture: Architecture::X64,
        },
        VcRedistMode::Embed,
    ));
    world.registry.vc_after = Some(vc_key(51));
    (world, plan)
}

#[test]
fn vc_runtime_checks_installs_and_updates_and_uses_elevated_batch() {
    use nyanpasu_installer_core::vc_runtime::VcRuntime;
    for update in [false, true] {
        for before in [None, Some(50), Some(51), Some(52)] {
            for code in [0, 3010, 1638, 1603] {
                let (mut world, mut plan) = vc_world();
                plan.update = update;
                world.commands.exit = code;
                if let Some(minor) = before {
                    world.registry.keys.insert(
                        (
                            Hive::LocalMachine32,
                            r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64".into(),
                        ),
                        vc_key(minor),
                    );
                }
                VcRuntime
                    .on(Phase::BeforeInstall, &plan, &mut world.context())
                    .unwrap();
                let install = before.is_none_or(|v| v < 51);
                assert_eq!(world.vc_runtime.obtained, usize::from(install));
                assert_eq!(world.vc_runtime.verified, usize::from(install));
                assert_eq!(world.commands.tasks.len(), usize::from(install));
                if install {
                    assert_eq!(world.commands.tasks[0].1, TaskContext::Elevated);
                    assert!(matches!(
                        world.commands.tasks[0].0[0],
                        Task::InstallVcRuntime { .. }
                    ));
                }
                assert_eq!(
                    world.events.events.contains(&Event::RebootRequired),
                    install && code == 3010
                );
                assert_eq!(
                    world.prompter.prompts.len(),
                    usize::from(install && code == 1603)
                );
                assert_eq!(world.registry.vc_reads, if install { 2 } else { 1 });
            }
        }
    }
}

#[test]
fn vc_runtime_failure_policy_is_interactive_only_and_never_runs_unverified_code() {
    use nyanpasu_installer_core::vc_runtime::VcRuntime;
    for ui in UiMode::iter() {
        for failure in [
            "download",
            "signature",
            "elevation",
            "batch",
            "missing_after",
        ] {
            for cancel in [false, true] {
                let (mut world, mut plan) = vc_world();
                plan.args.ui = ui;
                world.prompter.decline = cancel;
                match failure {
                    "download" => world.vc_runtime.fail_obtain = true,
                    "signature" => world.vc_runtime.fail_verify = true,
                    "elevation" => world.commands.declined = true,
                    "batch" => world.commands.fail = true,
                    _ => world.registry.vc_after = None,
                }
                let result = VcRuntime.on(Phase::BeforeInstall, &plan, &mut world.context());
                assert_eq!(result.is_err(), ui == UiMode::Interactive && cancel);
                assert_eq!(
                    world.prompter.prompts.len(),
                    usize::from(ui == UiMode::Interactive)
                );
                assert!(world.events.events.iter().any(|e| matches!(
                    e,
                    Event::Warning {
                        plugin: "VcRuntime",
                        ..
                    }
                )));
                if matches!(failure, "download" | "signature") {
                    assert!(world.commands.tasks.is_empty());
                }
            }
        }
    }
}

#[test]
fn hook_options_share_switches_defaults_and_preservation_policy() {
    use nyanpasu_installer_core::options::*;
    for raw in [
        "/ADD_TO_PATH /NO_ADD_TO_PATH",
        "/no_add_to_path /add_to_path",
    ] {
        let args = Args::parse(raw).unwrap();
        assert!(!defaults(&args, false, None)[PATH].checked);
        assert!(args.unknown.is_empty());
    }
    let args = Args::parse("/S /NO_START_MENU_SHORTCUT /AUTOSTART").unwrap();
    let opts = defaults(&args, false, None);
    assert!(
        !opts[PATH].checked && opts[DESKTOP].checked && !opts[START].checked && opts[AUTO].checked
    );
    assert!(
        defaults(&Args::parse("/P /UPDATE").unwrap(), true, None)
            .values()
            .all(|v| v.preserve)
    );
}
fn expandable(text: &str) -> Value {
    Value::Raw {
        kind: 2,
        bytes: text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect(),
    }
}
#[test]
fn cli_preference_is_not_proof_of_ownership() {
    for prior in [None, Some("0"), Some("1")] {
        for live in [false, true] {
            let (mut world, mut plan) = World::upgrade();
            plan.manifest.plugins.cli_path = true;
            let key = (
                Hive::CurrentUser,
                detect::uninstall_key(&plan.manifest.product),
            );
            if let Some(pref) = prior {
                world
                    .registry
                    .keys
                    .get_mut(&key)
                    .unwrap()
                    .insert("CliInPath".into(), Value::String(pref.into()));
            }
            let env = (Hive::CurrentUser, "Environment".into());
            let text = if live {
                "%USERPROFILE%;/install"
            } else {
                "%USERPROFILE%"
            };
            world
                .registry
                .keys
                .insert(env.clone(), [("Path".into(), expandable(text))].into());
            plan.args = Args::parse("/P /UPDATE").unwrap();
            plan.choices.options =
                nyanpasu_installer_core::options::defaults(&plan.args, true, None);
            world.execute(&Engine::new(vec![]), &plan).unwrap();
            assert_eq!(world.registry.keys[&env]["Path"], expandable(text));
            let receipt =
                InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
                    .unwrap()
                    .receipts;
            assert_eq!(receipt.path_observed, live);
            assert!(!receipt.path_owned);
            if let Some(pref) = prior {
                assert_eq!(
                    world.registry.keys[&key]["CliInPath"],
                    Value::String(pref.into())
                );
            }
        }
    }
}
#[test]
fn explicit_path_opt_out_removes_only_a_recorded_addition() {
    for owned in [false, true] {
        let (mut world, mut plan) = World::upgrade();
        plan.manifest.plugins.cli_path = true;
        if let InstallKind::Recorded(r) = &mut plan.existing.as_mut().unwrap().kind {
            r.receipts.path_owned = owned;
        }
        world.seed_inventory(&plan);
        let env = (Hive::CurrentUser, "Environment".into());
        world.registry.keys.insert(
            env.clone(),
            [("Path".into(), expandable("%TEMP%;/install"))].into(),
        );
        plan.args = Args::parse("/NO_ADD_TO_PATH /UPDATE").unwrap();
        plan.choices.options = nyanpasu_installer_core::options::defaults(&plan.args, true, None);
        world.execute(&Engine::new(vec![]), &plan).unwrap();
        assert_eq!(
            world.registry.keys[&env]["Path"],
            expandable(if owned { "%TEMP%" } else { "%TEMP%;/install" })
        );
    }
}
#[test]
fn crash_during_hook_writes_replays_before_files_and_commit_wins() {
    use nyanpasu_installer_core::integration::recover_pending;
    let setup = || {
        let (mut world, mut plan) = World::upgrade();
        plan.manifest.plugins.cli_path = true;
        plan.choices.options.get_mut("autostart").unwrap().checked = true;
        for path in ["Environment", nyanpasu_installer_core::system_state::RUN] {
            world.registry.keys.insert(
                (Hive::CurrentUser, path.into()),
                [("Other".into(), Value::String("preserve".into()))].into(),
            );
        }
        (world, plan)
    };
    let (mut baseline, plan) = setup();
    baseline.execute(&Engine::new(vec![]), &plan).unwrap();
    for n in 1..=baseline.registry.writes {
        let (mut world, plan) = setup();
        let files = world.fs.snapshot();
        let keys = world.registry.keys.clone();
        let links = world.shell.links.clone();
        world.registry.die_after = Some(n);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || world.execute(&Engine::new(vec![]), &plan)
            ))
            .is_err()
        );
        recover_pending(
            &plan.manifest.product,
            plan.choices.scope,
            &mut world.registry,
            &mut world.shell,
            &mut world.fs,
            &mut world.events,
        )
        .unwrap();
        transaction::recover_stale(&mut world.fs, &plan.choices.directory, &mut world.events)
            .unwrap();
        if n == baseline.registry.writes {
            assert_eq!(world.registry.keys, baseline.registry.keys);
            assert_eq!(world.fs.snapshot(), baseline.fs.snapshot());
        } else {
            // A newly created preference key can be empty after field-level
            // recovery. Never delete its container over a concurrent sibling.
            world.registry.keys.retain(|_, k| !k.is_empty());
            assert_eq!(world.registry.keys, keys, "write {n}");
            assert_eq!(world.shell.links, links, "write {n}");
            assert_eq!(world.fs.snapshot(), files, "write {n}");
        }
    }
}
#[test]
fn update_requires_one_matching_hive_and_same_variant() {
    let (mut world, mut plan) = World::upgrade();
    let user = plan.existing.clone().unwrap();
    let machine = ExistingInstall {
        directory: "/machine".into(),
        scope: Scope::AllUsers,
        ..user.clone()
    };
    let both = vec![user, machine];
    assert!(detect::select_instance(&mut world.fs, both.clone(), true, None).is_err());
    assert!(
        detect::select_instance(&mut world.fs, both.clone(), true, Some(Path::new("/wrong")))
            .is_err()
    );
    assert_eq!(
        detect::select_instance(&mut world.fs, both, true, Some(Path::new("/machine")))
            .unwrap()
            .unwrap()
            .scope,
        Scope::AllUsers
    );
    plan.manifest.plugins.webview = WebViewMode::Download;
    assert!(world.execute(&Engine::new(vec![]), &plan).is_err());
}

#[test]
fn missing_runtime_after_successful_bootstrapper_fails_preflight() {
    let (mut world, mut plan) = World::setup();
    world.webview.missing_after_success = true;
    plan.manifest.plugins.webview = WebViewMode::Download;
    assert!(
        world
            .execute(&Engine::new(plugins::builtins()), &plan)
            .is_err()
    );
    assert!(world.fs.files.is_empty());
    assert_eq!(world.webview.detects, 2);
}

#[test]
fn legacy_cleanup_failure_keeps_signed_repair_and_retry_inventory() {
    let exercise = |kind| {
        let (mut world, mut plan) = World::upgrade();
        plan.mode = Mode::Uninstall;
        plan.update = false;
        plan.existing.as_mut().unwrap().kind = kind;
        world.seed_inventory(&plan);
        world.commands.pending = true;
        world.commands.declined = true;
        let engine = Engine::new(plugins::builtins());
        assert!(world.execute(&engine, &plan).is_err());
        let key = (
            Hive::CurrentUser,
            detect::uninstall_key(&plan.manifest.product),
        );
        assert!(world.registry.keys[&key].contains_key("PendingCleanup"));
        assert!(
            world
                .fs
                .bytes("/install/.nyanpasu-repair/uninstall.exe")
                .is_some()
        );
        let saved = InstallRecord::from_json(
            world
                .fs
                .bytes("/install/.nyanpasu-repair/record.json")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved.main_binary_name, "old.exe");
        assert!(saved.installed_paths.iter().any(|p| p == "old.exe"));
        plan.existing.as_mut().unwrap().kind = InstallKind::Recorded(Box::new(saved));
        world.commands.declined = false;
        world.execute(&engine, &plan).unwrap();
        assert!(!world.registry.keys.contains_key(&key));
        assert!(
            world
                .fs
                .bytes("/install/.nyanpasu-repair/uninstall.exe")
                .is_none()
        );
    };
    exercise(InstallKind::Nsis);
    exercise(InstallKind::known_files(b"bad record"));
}

#[test]
fn nsis_adoption_and_renamed_autostart_preserve_arguments_and_casing() {
    use nyanpasu_installer_core::{options, system_state::RUN};
    let (mut world, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().kind = InstallKind::Nsis;
    world.seed_inventory(&plan);
    plan.manifest.plugins.cli_path = true;
    plan.manifest.plugins.run_value = Some("Launch".into());
    plan.choices.options = options::defaults(&plan.args, true, None);
    let arp = (
        Hive::CurrentUser,
        detect::uninstall_key(&plan.manifest.product),
    );
    world
        .registry
        .keys
        .get_mut(&arp)
        .unwrap()
        .insert("cliINpath".into(), Value::String("1".into()));
    world.registry.keys.insert(
        (Hive::CurrentUser, "Environment".into()),
        [("pAtH".into(), Value::String("Other;/INSTALL".into()))].into(),
    );
    let run = (Hive::CurrentUser, RUN.into());
    world.registry.keys.insert(
        run.clone(),
        [(
            "LAUNCH".into(),
            Value::String("/install/old.exe --flag \"arg 2\"".into()),
        )]
        .into(),
    );
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    let record =
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap();
    assert!(record.receipts.path_owned);
    assert_eq!(
        world.registry.keys[&run]["LAUNCH"],
        Value::String(format!(
            "\"{}\" --flag \"arg 2\"",
            plan.choices.directory.join("new.exe").display()
        ))
    );
}

#[test]
fn record_extensions_survive_upgrade_and_future_records_are_not_taken_over() {
    let (mut world, plan) = World::upgrade();
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    let record =
        InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
            .unwrap();
    assert_eq!(
        record.extensions,
        vec![serde_json::json!({"future":{"value":7}})]
    );
    world.fs.seed(
        "/install/install-manifest.json",
        br#"{"format_version":42,"extensions":[1]}"#,
    );
    assert!(
        detect::detect_scope(
            &mut world.registry,
            &mut world.fs,
            &plan.manifest.product,
            Scope::CurrentUser,
            &mut world.events
        )
        .is_err()
    );
}

#[test]
fn detection_preserves_pending_work_and_rejects_cross_account_replay() {
    let (mut world, mut plan) = World::upgrade();
    plan.choices.scope = Scope::AllUsers;
    plan.existing.as_mut().unwrap().scope = Scope::AllUsers;
    world.registry.sid = "S-1-A".into();
    world.registry.die_after = Some(1);
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || world.execute(&Engine::new(vec![]), &plan)
        ))
        .is_err()
    );
    let before = world.fs.snapshot();
    let keys = world.registry.keys.clone();
    let _ = detect::detect(
        &mut world.registry,
        &mut world.fs,
        &plan.manifest.product,
        &mut world.events,
    );
    world.registry.sid = "S-1-B".into();
    assert!(
        nyanpasu_installer_core::integration::recover_selected(
            &plan.manifest.product,
            Scope::AllUsers,
            &plan.choices.directory,
            &mut world.registry,
            &mut world.shell,
            &mut world.fs,
            &mut world.events
        )
        .is_err()
    );
    assert_eq!(world.fs.snapshot(), before);
    assert_eq!(world.registry.keys, keys);
}

#[test]
fn same_product_msi_and_concurrent_setup_are_rejected() {
    let (mut world, plan) = World::setup();
    let p = &plan.manifest.product;
    let msi = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{00000000-1111-2222-3333-000000000000}";
    let foreign = msi.replace("1111", "0000");
    world.registry.unreadable = Some(foreign.clone());
    world
        .registry
        .keys
        .insert((Hive::CurrentUser, foreign), Key::new());
    detect::reject_msi(&mut world.registry, p).unwrap();
    world.registry.keys.insert(
        (Hive::LocalMachine32, msi.into()),
        [
            ("DisplayName".into(), Value::String(p.name.clone())),
            ("Publisher".into(), Value::String(p.manufacturer.clone())),
            (
                "UninstallString".into(),
                Value::String("MsiExec.exe /X{...}".into()),
            ),
        ]
        .into(),
    );
    assert!(detect::reject_msi(&mut world.registry, p).is_err());
    world.registry.keys.clear();
    world
        .registry
        .keys
        .insert((Hive::CurrentUser, detect::uninstall_key(p)), Key::new());
    assert!(world.execute(&Engine::new(vec![]), &plan).is_err());
    assert!(world.fs.files.is_empty());
}

#[test]
fn extension_cli_probe_snapshot_apply_and_rollback_use_one_engine() {
    use nyanpasu_installer_core::{
        engine::Probe,
        integration::{Error, HookJournal},
        options::{HookOptionSpec, Options},
    };
    struct Extension;
    impl Plugin for Extension {
        fn name(&self) -> &'static str {
            "Extension"
        }
        fn options(&self) -> &'static [HookOptionSpec] {
            &[HookOptionSpec {
                id: "test",
                enable: "/TEST",
                disable: "/NO_TEST",
                interactive: false,
                unattended: false,
                shortcut: false,
            }]
        }
        fn probe_defaults(
            &self,
            _: &ExistingInstall,
            _: &Manifest,
            _: &mut Probe<'_>,
            options: &mut Options,
        ) -> io::Result<()> {
            options.get_mut("test").unwrap().checked = true;
            Ok(())
        }
        fn apply(
            &self,
            plan: &Plan,
            cx: &mut Context<'_>,
            journal: &mut HookJournal,
        ) -> Result<(), Error> {
            journal.preference(cx, plan, "Extension", Some(Value::Dword(1)))?;
            Err(Error::Registry {
                hive: Hive::CurrentUser,
                path: "forced".into(),
                source: injected(),
            })
        }
    }
    let engine = Engine::new(vec![Box::new(Extension)]);
    let (mut world, plan) = World::upgrade();
    let args = engine.parse("/TEST").unwrap();
    assert!(args.options["test"]);
    let mut wizard = Wizard::new(
        args,
        plan.existing,
        plan.manifest,
        defaults(),
        Workflow::Setup,
    )
    .unwrap();
    wizard
        .probe_options(&engine, &mut world.registry, &mut world.shell)
        .unwrap();
    let snapshot = Plan::from_wizard(&wizard);
    assert!(snapshot.choices.options["test"].checked);
    assert!(world.execute(&engine, &snapshot).is_err());
    assert!(
        !world
            .registry
            .keys
            .values()
            .any(|k| k.contains_key("Extension"))
    );
}

#[test]
fn concurrent_path_same_value_never_claimed_or_undone() {
    for fail in [false, true] {
        let (mut world, mut plan) = World::setup();
        plan.manifest.plugins.cli_path = true;
        let env = (Hive::CurrentUser, "Environment".into());
        let added = expandable(&plan.choices.directory.to_string_lossy());
        world.registry.path_race = Some(added.clone());
        world.registry.fail_at = fail.then_some(1);
        assert_eq!(world.execute(&Engine::new(vec![]), &plan).is_err(), fail);
        assert_eq!(world.registry.keys[&env]["PATH"], added);
        if !fail {
            let record =
                InstallRecord::from_json(world.fs.bytes("/install/install-manifest.json").unwrap())
                    .unwrap();
            assert!(!record.receipts.path_owned);
        }
    }
}

#[test]
fn deselecting_autostart_removes_only_our_approved_value() {
    use nyanpasu_installer_core::{
        options,
        system_state::{APPROVED, RUN},
    };
    let (mut world, mut plan) = World::upgrade();
    plan.manifest.plugins.run_value = Some("Launch".into());
    plan.args = Args::parse("/NO_AUTOSTART /NS").unwrap();
    plan.choices.options = options::defaults(&plan.args, true, None);
    assert!(plan.choices.options[options::DESKTOP].disabled);
    assert!(!plan.choices.options[options::AUTO].disabled);
    world.registry.keys.insert(
        (Hive::CurrentUser, RUN.into()),
        [(
            "LAUNCH".into(),
            Value::String("/install/old.exe --flag".into()),
        )]
        .into(),
    );
    world.registry.keys.insert(
        (Hive::CurrentUser, APPROVED.into()),
        [
            ("Launch".into(), Value::Dword(1)),
            ("Sibling".into(), Value::Dword(2)),
        ]
        .into(),
    );
    world.execute(&Engine::new(vec![]), &plan).unwrap();
    assert!(world.registry.keys[&(Hive::CurrentUser, RUN.into())].is_empty());
    assert_eq!(
        world.registry.keys[&(Hive::CurrentUser, APPROVED.into())],
        [("Sibling".into(), Value::Dword(2))].into()
    );
}

#[test]
fn another_installation_protects_shared_user_data() {
    let (mut world, mut plan) = World::upgrade();
    plan.mode = Mode::Uninstall;
    plan.update = false;
    plan.choices.remove_data = true;
    world.registry.keys.insert(
        (
            Hive::LocalMachine,
            detect::uninstall_key(&plan.manifest.product),
        ),
        Key::new(),
    );
    plugins::remove_app_data::RemoveAppData
        .on(Phase::AfterUninstall, &plan, &mut world.context())
        .unwrap();
    assert!(world.commands.tasks.is_empty());
    assert!(world.events.events.iter().any(|e| matches!(
        e,
        Event::Warning {
            plugin: "RemoveAppData",
            ..
        }
    )));
}

#[test]
fn locked_inventory_rejects_unexpected_missing_and_changed_records() {
    let engine = Engine::new(plugins::builtins());
    let record = "/install/install-manifest.json";
    let check = |mut world: World, plan: Plan| {
        let before = world.fs.files.clone();
        let error = world.execute(&engine, &plan).unwrap_err();
        assert!(
            matches!(
                error,
                nyanpasu_installer_core::engine::Error::Location { .. }
            ),
            "{error:?}"
        );
        assert_eq!(before, world.fs.files);
    };
    let (mut world, plan) = World::setup();
    world.fs.seed(record, br#"{"format_version":99}"#);
    check(world, plan);
    let (world, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().kind = InstallKind::Nsis;
    check(world, plan);
    let (mut world, plan) = World::upgrade();
    world.fs.files.remove(&path_key(Path::new(record)));
    check(world, plan);
    let (mut world, plan) = World::upgrade();
    let mut changed = InstallRecord::from_json(world.fs.bytes(record).unwrap()).unwrap();
    changed.fixed_webview = Some(false);
    world.fs.seed(record, &changed.to_json().unwrap());
    check(world, plan);
    let (mut world, mut plan) = World::upgrade();
    plan.existing.as_mut().unwrap().kind = InstallKind::known_files(b"bad record");
    world.fs.seed(record, b"changed");
    check(world, plan);
}

#[test]
fn interrupted_retirement_retries_only_unchanged_repair_files() {
    let engine = Engine::new(plugins::builtins());
    for name in ["uninstall.exe", "record.json", "retired.json"] {
        let (mut world, mut plan) = World::upgrade();
        plan.mode = Mode::Uninstall;
        plan.update = false;
        let path = format!("/install/.nyanpasu-repair/{name}");
        world.fs.locked_file = Some(path.clone());
        assert!(world.execute(&engine, &plan).is_err());
        assert!(!world.registry.keys.contains_key(&(
            Hive::CurrentUser,
            detect::uninstall_key(&plan.manifest.product)
        )));
        let saved = world.fs.bytes(&path).unwrap().to_vec();
        world.fs.locked_file = None;
        world.fs.seed(&path, b"replacement");
        assert!(world.execute(&engine, &plan).is_err());
        assert_eq!(world.fs.bytes(&path), Some(b"replacement".as_slice()));
        world.fs.seed(&path, &saved);
        world.execute(&engine, &plan).unwrap();
        assert!(
            !world
                .fs
                .files
                .keys()
                .any(|p| p.contains(".nyanpasu-repair"))
        );
        assert!(world.fs.bytes("/install/user.txt").is_some());
    }
}

#[test]
fn service_retry_keeps_arp_until_residue_is_reconciled() {
    let (mut world, mut plan) = World::upgrade();
    let engine = Engine::new(plugins::builtins());
    plan.mode = Mode::Uninstall;
    plan.update = false;
    plan.manifest.plugins.service = Some(ServiceOptions {
        name: "test-service".into(),
        path: "{ProgramData}/b1/service.exe".into(),
        data_dir: "{ProgramData}/b1".into(),
    });
    let key = (
        Hive::CurrentUser,
        detect::uninstall_key(&plan.manifest.product),
    );
    world.commands.pending = true;
    world.commands.exit = 1;
    assert!(world.execute(&engine, &plan).is_err());
    world.commands.tasks.clear();
    world.commands.pending = false;
    assert!(world.execute(&engine, &plan).is_err());
    assert!(matches!(
        world.commands.tasks[0].0.as_slice(),
        [Task::RemoveService { .. }]
    ));
    assert!(world.registry.keys[&key].contains_key("PendingCleanup"));
    world.commands.exit = 0;
    world.execute(&engine, &plan).unwrap();
    assert!(!world.registry.keys.contains_key(&key));
}
