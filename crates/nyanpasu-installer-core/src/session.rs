//! Frontend facade. One session thread owns all UI state; one worker owns effects.
use crate::{
    cli::UiMode,
    detect::{Registry, VersionRelation, compare},
    engine::{Context, Engine, Mode, Plan},
    events::{
        Answer, Dependency, DependencyKind, DependencyState, Detail, Event, Events, Prompt,
        Prompter, StepKind,
    },
    integration::Shell,
    model::{Choices, Maintenance, Scope},
    plugins::{Commands, Folders, Processes, WebView},
    transaction::{Fs, Payload},
    wizard::{Access, Action, FailureKind, Screen, StartAction, Wizard},
};
use snafu::Snafu;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use strum::IntoEnumIterator;

/// Cheap OS observations used before starting a worker or accepting a path.
pub trait Environment: Send {
    fn access(&mut self, directory: &Path) -> io::Result<Access>;
    fn normalize(&mut self, directory: &Path) -> io::Result<PathBuf>;
}
/// Elevation is an executable effect; the parent forwards the child's exact exit code.
pub trait Elevation: Send {
    fn relaunch(&mut self, raw_arguments: &str) -> io::Result<i32>;
}
/// Session log sink. `open` chooses the per-product temporary log path.
pub trait Log: Send {
    fn open(&mut self, product: &str) -> io::Result<PathBuf>;
    fn append(&mut self, line: &LogLine) -> io::Result<()>;
}
/// Monotonic clock for progress publication; fakes need no sleeping.
pub trait Clock: Send {
    fn now(&self) -> Duration;
}
pub struct MonotonicClock(Instant);
impl Default for MonotonicClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl Clock for MonotonicClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// Owned worker ports. Plugins only receive the restricted `Context` view.
pub struct Ports {
    /// Detection warnings collected before the session starts.
    pub initial_events: Vec<Event>,
    /// Verified license auxiliary, decoded by the composition root.
    pub license_text: Option<String>,
    pub fs: Box<dyn Fs>,
    pub registry: Box<dyn Registry>,
    pub shell: Box<dyn Shell>,
    pub processes: Box<dyn Processes>,
    pub commands: Box<dyn Commands>,
    pub folders: Box<dyn Folders>,
    pub webview: Box<dyn WebView>,
    pub vc_runtime: Box<dyn crate::vc_runtime::Runtime>,
    pub payload: Box<dyn Payload>,
    pub elevation: Box<dyn Elevation>,
}
impl Ports {
    fn context<'a>(
        &'a mut self,
        events: &'a mut dyn Events,
        prompter: &'a mut dyn Prompter,
    ) -> Context<'a> {
        Context {
            fs: &mut *self.fs,
            registry: &mut *self.registry,
            shell: &mut *self.shell,
            processes: &mut *self.processes,
            commands: &mut *self.commands,
            folders: &mut *self.folders,
            webview: &mut *self.webview,
            vc_runtime: &mut *self.vc_runtime,
            events,
            prompter,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogLine {
    Event(Event),
    Failure {
        kind: FailureKind,
        technical: String,
    },
    Completed {
        exit_code: i32,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Pending,
    Running,
    Complete,
    Failed,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub kind: StepKind,
    pub state: StepState,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPrompt {
    pub id: u64,
    pub prompt: Prompt,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub technical: String,
}
/// Evaluated primary-button meaning; frontends only translate this value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryAction {
    Install,
    Upgrade,
    Downgrade,
    Reinstall,
    Uninstall,
    Back,
    Finish,
    Close,
}

/// Complete, revisioned render model. Strings are paths, names, or technical diagnostics.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub product: crate::model::Product,
    pub license_text: Option<String>,
    pub revision: u64,
    pub screen: Screen,
    pub primary_action: Option<PrimaryAction>,
    pub choices: Choices,
    pub actions: Vec<Action>,
    pub scopes: Vec<Scope>,
    pub maintenance_choices: Vec<Maintenance>,
    pub location_locked: bool,
    pub directory_unwritable: bool,
    pub has_license: bool,
    pub show_storage_hint: bool,
    pub license_name: String,
    pub existing_version: Option<semver::Version>,
    pub relation: Option<VersionRelation>,
    pub steps: Vec<Step>,
    pub dependencies: Vec<Dependency>,
    pub progress: f64,
    pub detail: Detail,
    pub pending_prompt: Option<PendingPrompt>,
    pub failure: Option<Failure>,
    pub log_lines: Vec<LogLine>,
    pub log_path: PathBuf,
    pub ready: bool,
    pub busy: bool,
    /// Hide the parent's UI while the elevation port waits for the child.
    pub elevating: bool,
    pub can_cancel: bool,
    pub can_finish: bool,
    pub can_close: bool,
    pub exit_code: Option<i32>,
    pub should_close: bool,
    pub reboot_required: bool,
}
/// Each update is a full snapshot; clients may discard lower revisions.
pub type Update = Snapshot;
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Installer session disconnected"))]
    Disconnected,
    #[snafu(display("Wizard operation failed: {source}"))]
    Wizard { source: crate::wizard::Error },
    #[snafu(display("Cannot observe installation directory"))]
    Observe { source: io::Error },
    #[snafu(display("Cannot create installer log"))]
    Log { source: io::Error },
    #[snafu(display("Cannot spawn installer thread"))]
    Spawn { source: io::Error },
    #[snafu(display("Operation unavailable in current session state"))]
    Unavailable,
    #[snafu(display("Prompt {id} is no longer pending"))]
    Prompt { id: u64 },
}

enum Command {
    Next,
    Back,
    Customize,
    QuickInstall,
    ShowLicense,
    Scope(Scope),
    Directory(PathBuf),
    Maintenance(Maintenance),
    Option(String, bool),
    RemoveData(bool),
    Launch(bool),
    Language(String),
    Start,
    Finish,
    Answer(u64, Answer),
    Cancel,
}
enum Message {
    Command(Command, Sender<Result<(), Error>>),
    Subscribe(Sender<Update>),
    Event(Event),
    Prompt(Prompt, Sender<Answer>),
    Done(Job, Result<i32, Failure>),
    Shutdown,
}
#[derive(Clone, Copy)]
enum Job {
    Init,
    Execute,
    Elevate,
    Finish,
}
enum Work {
    Run(Job, Box<Plan>),
    Stop,
}
struct ClientInner {
    tx: Sender<Message>,
    snapshot: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for ClientInner {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.tx.send(Message::Shutdown);
    }
}
/// Cloneable domain facade. Calls acknowledge policy changes, never wait for engine work.
#[derive(Clone)]
pub struct InstallerClient(Arc<ClientInner>);
impl InstallerClient {
    fn command(&self, command: Command) -> Result<(), Error> {
        let (tx, rx) = mpsc::channel();
        self.0
            .tx
            .send(Message::Command(command, tx))
            .map_err(|_| Error::Disconnected)?;
        rx.recv().map_err(|_| Error::Disconnected)?
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.snapshot.lock().unwrap().clone()
    }
    pub fn subscribe(&self) -> Receiver<Update> {
        let (tx, rx) = mpsc::channel();
        let _ = self.0.tx.send(Message::Subscribe(tx));
        rx
    }
    #[allow(clippy::should_implement_trait)]
    pub fn next(&self) -> Result<(), Error> {
        self.command(Command::Next)
    }
    pub fn back(&self) -> Result<(), Error> {
        self.command(Command::Back)
    }
    pub fn customize(&self) -> Result<(), Error> {
        self.command(Command::Customize)
    }
    pub fn quick_install(&self) -> Result<(), Error> {
        self.command(Command::QuickInstall)
    }
    pub fn show_license(&self) -> Result<(), Error> {
        self.command(Command::ShowLicense)
    }
    pub fn select_scope(&self, value: Scope) -> Result<(), Error> {
        self.command(Command::Scope(value))
    }
    pub fn set_install_dir(&self, value: PathBuf) -> Result<(), Error> {
        self.command(Command::Directory(value))
    }
    pub fn choose_maintenance(&self, value: Maintenance) -> Result<(), Error> {
        self.command(Command::Maintenance(value))
    }
    pub fn set_option(&self, id: String, value: bool) -> Result<(), Error> {
        self.command(Command::Option(id, value))
    }
    pub fn set_remove_data(&self, value: bool) -> Result<(), Error> {
        self.command(Command::RemoveData(value))
    }
    pub fn set_launch_after(&self, value: bool) -> Result<(), Error> {
        self.command(Command::Launch(value))
    }
    pub fn set_language(&self, value: String) -> Result<(), Error> {
        self.command(Command::Language(value))
    }
    pub fn start(&self) -> Result<(), Error> {
        self.command(Command::Start)
    }
    pub fn finish(&self) -> Result<(), Error> {
        self.command(Command::Finish)
    }
    pub fn answer(&self, id: u64, answer: Answer) -> Result<(), Error> {
        self.command(Command::Answer(id, answer))
    }
    pub fn cancel(&self) -> Result<(), Error> {
        self.command(Command::Cancel)
    }
}

/// Session entry point. Initial recovery and Init complete before actions become enabled.
pub struct Session;
impl Session {
    pub fn spawn(
        mut wizard: Wizard,
        mut ports: Ports,
        engine: Engine,
        mut environment: Box<dyn Environment>,
        mut log: Box<dyn Log>,
        clock: Box<dyn Clock>,
    ) -> Result<InstallerClient, Error> {
        wizard
            .normalize(&mut *ports.fs)
            .map_err(|source| Error::Observe { source })?;
        let log_path = log
            .open(&wizard.manifest().product.name)
            .map_err(|source| Error::Log { source })?;
        let (tx, rx) = mpsc::channel();
        let (work_tx, work_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut view = initial(&wizard, log_path);
        view.license_text = ports.license_text.take();
        let snapshot = Arc::new(Mutex::new(view));
        let client = InstallerClient(Arc::new(ClientInner {
            tx: tx.clone(),
            snapshot: snapshot.clone(),
            cancel: cancel.clone(),
        }));
        let access = environment
            .access(&wizard.choices().directory)
            .map_err(|source| Error::Observe { source })?;
        let recover_on_init = access.directory_writable
            && (wizard.choices().scope != crate::Scope::AllUsers || access.elevated);
        let worker_cancel = cancel.clone();
        let worker = thread::Builder::new()
            .name("installer-worker".into())
            .spawn(move || worker_loop(ports, engine, work_rx, tx, worker_cancel, recover_on_init))
            .map_err(|source| Error::Spawn { source })?;
        work_tx
            .send(Work::Run(Job::Init, Box::new(Plan::from_wizard(&wizard))))
            .map_err(|_| Error::Disconnected)?;
        thread::Builder::new()
            .name("installer-session".into())
            .spawn(move || {
                let mut state = State {
                    view: snapshot.lock().unwrap().clone(),
                    shared: snapshot.clone(),
                    wizard,
                    environment,
                    log,
                    clock,
                    work: work_tx,
                    cancel,
                    subscribers: vec![],
                    prompt_answer: None,
                    prompt_id: 0,
                    progress: ProgressBuffer::default(),
                };
                state.run(rx);
                let _ = state.work.send(Work::Stop);
                let _ = worker.join();
            })
            .map_err(|source| Error::Spawn { source })?;
        Ok(client)
    }
}
fn initial(w: &Wizard, log_path: PathBuf) -> Snapshot {
    Snapshot {
        reboot_required: false,
        product: w.manifest().product.clone(),
        license_text: None,
        revision: 0,
        screen: w.screen(),
        primary_action: None,
        choices: w.choices().clone(),
        actions: vec![],
        scopes: vec![],
        maintenance_choices: vec![],
        location_locked: w.existing().is_some(),
        directory_unwritable: false,
        has_license: w.manifest().has_license,
        show_storage_hint: w.manifest().plugins.dir_pointer.is_some(),
        license_name: w
            .manifest()
            .plugins
            .license_name
            .clone()
            .unwrap_or_default(),
        existing_version: w.existing().map(|e| e.version.clone()),
        relation: w
            .existing()
            .map(|e| compare(&e.version, &w.manifest().product.version)),
        steps: vec![],
        dependencies: vec![],
        progress: 0.0,
        detail: Detail::None,
        pending_prompt: None,
        failure: w.failure().map(|kind| Failure {
            kind,
            technical: String::new(),
        }),
        log_lines: vec![],
        log_path,
        ready: false,
        busy: true,
        elevating: false,
        can_cancel: false,
        can_finish: false,
        can_close: false,
        exit_code: None,
        should_close: false,
    }
}
struct State {
    wizard: Wizard,
    view: Snapshot,
    shared: Arc<Mutex<Snapshot>>,
    environment: Box<dyn Environment>,
    log: Box<dyn Log>,
    clock: Box<dyn Clock>,
    work: Sender<Work>,
    cancel: Arc<AtomicBool>,
    subscribers: Vec<Sender<Update>>,
    prompt_answer: Option<Sender<Answer>>,
    prompt_id: u64,
    progress: ProgressBuffer,
}
impl State {
    fn publish(&mut self) {
        self.view.screen = self.wizard.screen();
        self.view.primary_action = if !self.view.ready || self.view.busy {
            None
        } else {
            match self.wizard.screen() {
                Screen::License => Some(PrimaryAction::Back),
                Screen::Finished => Some(PrimaryAction::Finish),
                Screen::Failed => Some(PrimaryAction::Close),
                Screen::Progress | Screen::PassiveProgress => None,
                _ if self.wizard.choices().maintenance == Maintenance::Uninstall => {
                    Some(PrimaryAction::Uninstall)
                }
                _ => Some(match self.view.relation {
                    Some(VersionRelation::Upgrade) => PrimaryAction::Upgrade,
                    Some(VersionRelation::Downgrade) => PrimaryAction::Downgrade,
                    Some(VersionRelation::Same) => PrimaryAction::Reinstall,
                    None => PrimaryAction::Install,
                }),
            }
        };
        self.view.choices = self.wizard.choices().clone();
        self.view.directory_unwritable = self.wizard.directory_unwritable();
        self.view.actions = if self.view.ready && !self.view.busy {
            self.wizard.actions()
        } else {
            vec![]
        };
        self.view.scopes = Scope::iter()
            .filter(|s| {
                self.wizard.manifest().install_mode.allows(*s)
                    && self.wizard.existing().is_none_or(|e| e.scope == *s)
            })
            .collect();
        self.view.maintenance_choices = Maintenance::iter()
            .filter(|c| match c {
                Maintenance::Overwrite => self.wizard.overwrite_allowed(),
                Maintenance::UninstallFirst => self.wizard.overwrite_allowed(),
                Maintenance::Uninstall => self.view.relation == Some(VersionRelation::Same),
            })
            .collect();
        self.view.can_close = !self.view.busy;
        self.view.can_finish = self.view.ready
            && !self.view.busy
            && self.view.screen == Screen::Finished
            && !self.view.should_close;
        self.view.revision += 1;
        *self.shared.lock().unwrap() = self.view.clone();
        self.subscribers
            .retain(|s| s.send(self.view.clone()).is_ok());
    }
    fn log(&mut self, line: LogLine) {
        if let Err(error) = self.log.append(&line) {
            self.view.log_lines.push(LogLine::Event(Event::Warning {
                phase: crate::engine::Phase::Init,
                plugin: "Log",
                technical: error.to_string(),
            }));
        }
        let at = self
            .view
            .log_lines
            .iter()
            .position(is_live)
            .unwrap_or(self.view.log_lines.len());
        if is_live(&line) {
            self.live(match line {
                LogLine::Event(event) => event,
                _ => unreachable!(),
            });
        } else {
            self.view.log_lines.insert(at, line);
        }
    }
    fn failure(&mut self, failure: Failure) {
        self.view.log_lines.retain(|line| !is_live(line));
        self.wizard.fail(failure.kind);
        self.log(LogLine::Failure {
            kind: failure.kind,
            technical: failure.technical.clone(),
        });
        self.view.failure = Some(failure);
        self.view.exit_code = Some(1);
        self.view.should_close = self.wizard.args().ui != UiMode::Interactive;
        for step in &mut self.view.steps {
            if step.state == StepState::Running {
                step.state = StepState::Failed;
            }
        }
    }
    fn command(&mut self, command: Command) -> Result<(), Error> {
        match command {
            Command::Answer(id, answer) => {
                if self.view.pending_prompt.as_ref().map(|p| p.id) != Some(id) {
                    return Err(Error::Prompt { id });
                }
                if answer == Answer::Cancel {
                    self.cancel.store(true, Ordering::Release);
                }
                self.prompt_answer
                    .take()
                    .ok_or(Error::Prompt { id })?
                    .send(answer)
                    .map_err(|_| Error::Disconnected)?;
                self.view.pending_prompt = None;
                return Ok(());
            }
            Command::Cancel => {
                if !self.view.can_cancel {
                    return Err(Error::Unavailable);
                }
                self.cancel.store(true, Ordering::Release);
                if let Some(answer) = self.prompt_answer.take() {
                    let _ = answer.send(Answer::Cancel);
                }
                self.view.pending_prompt = None;
                return Ok(());
            }
            _ if !self.view.ready || self.view.busy => return Err(Error::Unavailable),
            _ => {}
        }
        let result = match command {
            Command::Next => self.wizard.next(),
            Command::Back => self.wizard.back(),
            Command::Customize => self.wizard.customize(),
            Command::QuickInstall => self.wizard.quick_install(),
            Command::ShowLicense => self.wizard.show_license(),
            Command::Scope(s) => self.wizard.select_scope(s),
            Command::Directory(path) => {
                let path = self
                    .environment
                    .normalize(&path)
                    .map_err(|source| Error::Observe { source })?;
                self.wizard.set_install_dir(path)
            }
            Command::Maintenance(m) => self.wizard.choose_maintenance(m),
            Command::Option(id, v) => self.wizard.set_option(&id, v),
            Command::RemoveData(v) => self.wizard.set_remove_data(v),
            Command::Launch(v) => self.wizard.set_launch_after(v),
            Command::Language(v) => self.wizard.set_language(v),
            Command::Start => {
                let access = self
                    .environment
                    .access(&self.wizard.choices().directory)
                    .map_err(|source| Error::Observe { source })?;
                let action = self
                    .wizard
                    .start(access)
                    .map_err(|source| Error::Wizard { source })?;
                if action == StartAction::DirectoryUnwritable {
                    if self.wizard.args().ui != UiMode::Interactive {
                        self.failure(Failure {
                            kind: FailureKind::DirectoryUnwritable,
                            technical: self.wizard.choices().directory.display().to_string(),
                        });
                    }
                    return Ok(());
                }
                self.view.busy = true;
                self.view.elevating = action == StartAction::Elevate;
                self.view.can_cancel = action == StartAction::Run;
                self.cancel.store(false, Ordering::Release);
                let plan = Plan::from_wizard(&self.wizard);
                let mut kinds = if plan.mode == Mode::Uninstall {
                    vec![
                        StepKind::StopApps,
                        StepKind::RemoveFiles,
                        StepKind::Register,
                    ]
                } else {
                    vec![
                        StepKind::StopApps,
                        StepKind::CopyFiles,
                        StepKind::Register,
                        StepKind::Shortcuts,
                    ]
                };
                self.view.dependencies = dependencies(&plan);
                if !self.view.dependencies.is_empty() {
                    kinds.insert(0, StepKind::Dependencies);
                }
                self.view.steps = kinds
                    .into_iter()
                    .map(|kind| Step {
                        kind,
                        state: StepState::Pending,
                    })
                    .collect();
                self.work
                    .send(Work::Run(
                        if action == StartAction::Elevate {
                            Job::Elevate
                        } else {
                            Job::Execute
                        },
                        Box::new(plan),
                    ))
                    .map_err(|_| Error::Disconnected)?;
                return Ok(());
            }
            Command::Finish => {
                if !self.view.can_finish {
                    return Err(Error::Unavailable);
                }
                self.view.busy = true;
                self.work
                    .send(Work::Run(
                        Job::Finish,
                        Box::new(Plan::from_wizard(&self.wizard)),
                    ))
                    .map_err(|_| Error::Disconnected)?;
                return Ok(());
            }
            Command::Answer(..) | Command::Cancel => unreachable!(),
        };
        result.map_err(|source| Error::Wizard { source })
    }
    fn apply_progress(&mut self, event: Event) {
        if let Event::Progress {
            step,
            done,
            total,
            detail,
        } = &event
        {
            if !self
                .view
                .steps
                .iter()
                .any(|s| s.kind == *step && s.state == StepState::Running)
            {
                self.log(LogLine::Event(Event::StepStarted { step: *step }));
            }
            if let Some(current) = self.view.steps.iter_mut().find(|s| s.kind == *step) {
                current.state = StepState::Running;
            }
            for s in &mut self.view.steps {
                if s.kind != *step && s.state == StepState::Running {
                    s.state = StepState::Complete;
                }
            }
            if *step == StepKind::Rollback && !self.view.steps.iter().any(|s| s.kind == *step) {
                self.view.steps.push(Step {
                    kind: *step,
                    state: StepState::Running,
                });
            }
            let fraction = if *total == 0 {
                0.0
            } else {
                (*done as f64 / *total as f64).clamp(0.0, 1.0)
            };
            let completed = self
                .view
                .steps
                .iter()
                .filter(|s| s.state == StepState::Complete)
                .count();
            self.view.progress =
                (completed as f64 + fraction) / self.view.steps.len().max(1) as f64;
            self.view.detail = detail.clone();
        }
        self.live(event);
    }
    fn live(&mut self, event: Event) {
        self.view.log_lines.retain(|line| !is_live(line));
        let line = LogLine::Event(event);
        if is_live(&line) {
            self.view.log_lines.push(line);
        }
    }

    fn flush_progress(&mut self) {
        if let Some(event) = self.progress.pending.take() {
            self.apply_update(event);
        }
    }
    fn apply_update(&mut self, event: Event) {
        if let Event::Dependency { kind, state } = &event {
            if let Some(child) = self.view.dependencies.iter_mut().find(|d| d.kind == *kind) {
                child.state = state.clone();
            }
            if self
                .view
                .steps
                .iter()
                .any(|s| s.kind == StepKind::Dependencies && s.state == StepState::Pending)
            {
                self.log(LogLine::Event(Event::StepStarted {
                    step: StepKind::Dependencies,
                }));
            }
            if let Some(parent) = self
                .view
                .steps
                .iter_mut()
                .find(|s| s.kind == StepKind::Dependencies)
            {
                parent.state = if self
                    .view
                    .dependencies
                    .iter()
                    .any(|d| d.state == DependencyState::Failed)
                {
                    StepState::Failed
                } else if self.view.dependencies.iter().all(|d| d.state.terminal()) {
                    StepState::Complete
                } else {
                    StepState::Running
                };
            }
            self.view.detail = Detail::Dependency {
                kind: *kind,
                state: state.clone(),
            };
            let complete = self
                .view
                .steps
                .iter()
                .filter(|s| s.state == StepState::Complete)
                .count();
            let fraction = self
                .view
                .dependencies
                .iter()
                .map(|d| if d.state.terminal() { 1.0 } else { 0.0 })
                .sum::<f64>()
                / self.view.dependencies.len().max(1) as f64;
            let parent_complete = self
                .view
                .steps
                .iter()
                .any(|s| s.kind == StepKind::Dependencies && s.state == StepState::Complete);
            self.view.progress = (complete as f64 + if parent_complete { 0.0 } else { fraction })
                / self.view.steps.len().max(1) as f64;
            if matches!(state, DependencyState::Downloading { .. }) {
                self.live(event);
            } else {
                self.view.log_lines.retain(|line| !is_live(line));
                self.log(LogLine::Event(event));
            }
        } else {
            self.apply_progress(event);
        }
    }
    fn event(&mut self, event: Event) {
        if event == Event::RebootRequired {
            self.view.reboot_required = true;
        }
        // Preserve step boundaries even if the next byte tick arrives within 17 ms.
        if let Event::Progress { step, .. } = &event
            && !self
                .view
                .steps
                .iter()
                .any(|s| s.kind == *step && s.state == StepState::Running)
        {
            self.flush_progress();
            self.apply_update(event);
            self.publish();
            return;
        }
        if matches!(
            event,
            Event::Progress { .. }
                | Event::Dependency {
                    state: DependencyState::Downloading { .. },
                    ..
                }
        ) {
            self.progress.pending = Some(event);
        } else {
            self.flush_progress();
            if matches!(&event, Event::Dependency { .. }) {
                self.apply_update(event);
                self.publish();
                return;
            }
            if matches!(
                &event,
                Event::FileExtracted { .. } | Event::Downloaded { .. }
            ) {
                self.view.log_lines.retain(|line| !is_live(line));
                self.view.detail = Detail::None;
            }
            if matches!(
                event,
                Event::Phase(
                    crate::engine::Phase::AfterInstall | crate::engine::Phase::AfterUninstall
                )
            ) {
                self.view.can_cancel = false;
            }
            self.log(LogLine::Event(event));
            self.publish();
        }
    }
    fn run(&mut self, rx: Receiver<Message>) {
        let mut shutting_down = false;
        loop {
            match rx.recv_timeout(Duration::from_millis(17)) {
                Ok(Message::Command(c, reply)) => {
                    let result = self.command(c);
                    self.publish();
                    let _ = reply.send(result);
                }
                Ok(Message::Subscribe(tx)) => {
                    let _ = tx.send(self.view.clone());
                    self.subscribers.push(tx);
                }
                Ok(Message::Event(e)) => self.event(e),
                Ok(Message::Prompt(prompt, answer)) => {
                    if self.cancel.load(Ordering::Acquire) {
                        let _ = answer.send(Answer::Cancel);
                    } else {
                        self.prompt_id += 1;
                        self.view.pending_prompt = Some(PendingPrompt {
                            id: self.prompt_id,
                            prompt,
                        });
                        self.prompt_answer = Some(answer);
                        self.publish();
                    }
                }
                Ok(Message::Done(job, result)) => {
                    if let Some(event) = self.progress.pending.take() {
                        self.apply_update(event);
                    }
                    self.view.busy = false;
                    self.view.elevating = false;
                    self.view.can_cancel = false;
                    self.view.pending_prompt = None;
                    self.prompt_answer = None;
                    match result {
                        Err(failure) => self.failure(failure),
                        Ok(code) => match job {
                            Job::Init => {
                                self.view.ready = true;
                                if self.wizard.failure().is_some() {
                                    self.view.exit_code = Some(1);
                                    self.view.should_close =
                                        self.wizard.args().ui != UiMode::Interactive;
                                }
                            }
                            Job::Execute => {
                                let _ = self.wizard.complete(Ok(()));
                                self.view.exit_code = Some(code);
                                self.view.should_close =
                                    self.wizard.args().ui != UiMode::Interactive;
                                for s in &mut self.view.steps {
                                    s.state = StepState::Complete;
                                }
                                self.view.progress = 1.0;
                                self.log(LogLine::Completed { exit_code: code });
                            }
                            Job::Elevate => {
                                self.view.exit_code = Some(code);
                                self.view.should_close = true;
                                self.log(LogLine::Completed { exit_code: code });
                            }
                            Job::Finish => {
                                self.view.should_close = true;
                            }
                        },
                    }
                    self.publish();
                    if shutting_down {
                        break;
                    }
                }
                Ok(Message::Shutdown) => {
                    self.cancel.store(true, Ordering::Release);
                    if let Some(answer) = self.prompt_answer.take() {
                        let _ = answer.send(Answer::Cancel);
                    }
                    if !self.view.busy {
                        break;
                    }
                    shutting_down = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(event) = self.progress.take_due(self.clock.now()) {
                self.apply_update(event);
                self.publish();
            }
        }
    }
}
struct WorkerEvents {
    tx: Sender<Message>,
    cancel: Arc<AtomicBool>,
}
impl Events for WorkerEvents {
    fn emit(&mut self, event: Event) {
        let _ = self.tx.send(Message::Event(event));
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}
struct WorkerPrompter(Sender<Message>);
impl Prompter for WorkerPrompter {
    fn ask(&mut self, prompt: Prompt) -> Answer {
        let (tx, rx) = mpsc::channel();
        if self.0.send(Message::Prompt(prompt, tx)).is_err() {
            return Answer::Cancel;
        }
        rx.recv().unwrap_or(Answer::Cancel)
    }
}
fn worker_loop(
    mut ports: Ports,
    engine: Engine,
    rx: Receiver<Work>,
    tx: Sender<Message>,
    cancel: Arc<AtomicBool>,
    recover_on_init: bool,
) {
    let mut events = WorkerEvents {
        tx: tx.clone(),
        cancel,
    };
    let mut prompter = WorkerPrompter(tx.clone());
    while let Ok(Work::Run(job, plan)) = rx.recv() {
        let result = (|| -> Result<i32, Box<dyn std::error::Error>> {
            match job {
                Job::Init => {
                    for event in std::mem::take(&mut ports.initial_events) {
                        events.emit(event);
                    }
                    if recover_on_init {
                        crate::integration::recover_selected(
                            &plan.manifest.product,
                            plan.choices.scope,
                            &plan.choices.directory,
                            &mut *ports.registry,
                            &mut *ports.shell,
                            &mut *ports.fs,
                            &mut events,
                        )?;
                    }
                    engine.initialize(&plan, &mut ports.context(&mut events, &mut prompter))?;
                }
                Job::Execute => {
                    let mut payload =
                        std::mem::replace(&mut ports.payload, Box::new(crate::payload::NoPayload));
                    engine.execute(
                        &plan,
                        &mut ports.context(&mut events, &mut prompter),
                        &mut *payload,
                    )?;
                }
                Job::Elevate => {
                    return Ok(ports
                        .elevation
                        .relaunch(&plan.args.elevated_command_line(&plan.choices)?)?);
                }
                Job::Finish => engine.finish(&plan, &mut ports.context(&mut events, &mut prompter)),
            }
            Ok(0)
        })()
        .map_err(|error| Failure {
            kind: if events.cancelled() {
                FailureKind::Cancelled
            } else if plan.mode == Mode::Uninstall {
                FailureKind::Uninstallation
            } else {
                FailureKind::Installation
            },
            technical: format!("{error:?}"),
        });
        if tx.send(Message::Done(job, result)).is_err() {
            break;
        }
    }
}

/// `/S` driver. Process prompts use the engine's automatic policy.
pub fn run_headless(client: &InstallerClient) -> i32 {
    #[cfg(windows)]
    crate::windows::attach_console();
    let updates = client.subscribe();
    let mut started = false;
    for snapshot in updates {
        if let Some(code) = snapshot.exit_code {
            if let Some(failure) = snapshot.failure {
                eprintln!("{:?}: {}", failure.kind, failure.technical);
            }
            return code;
        }
        if snapshot.ready && !snapshot.busy && !started {
            started = true;
            if let Err(error) = client.start() {
                eprintln!("{error}");
                return 1;
            }
        }
        if snapshot.directory_unwritable {
            eprintln!(
                "CurrentUser installation directory is not writable: {}",
                snapshot.choices.directory.display()
            );
            return 1;
        }
    }
    1
}

#[derive(Default)]
struct ProgressBuffer {
    last: Duration,
    pending: Option<Event>,
}
impl ProgressBuffer {
    fn take_due(&mut self, now: Duration) -> Option<Event> {
        if self.pending.is_some() && now.saturating_sub(self.last) >= Duration::from_millis(17) {
            self.last = now;
            self.pending.take()
        } else {
            None
        }
    }
}

fn is_live(line: &LogLine) -> bool {
    matches!(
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
    )
}
fn dependencies(plan: &Plan) -> Vec<Dependency> {
    if plan.mode == Mode::Uninstall {
        return vec![];
    }
    DependencyKind::iter()
        .filter_map(|kind| {
            let required = match kind {
                DependencyKind::VcRuntime => Some(Some(
                    plan.manifest.plugins.vc_runtime?.0.minimum.to_string(),
                )),
                DependencyKind::WebView2
                    if !matches!(
                        plan.manifest.plugins.webview,
                        crate::model::WebViewMode::Fixed | crate::model::WebViewMode::None
                    ) =>
                {
                    Some(None)
                }
                DependencyKind::WebView2 => None,
            }?;
            Some(Dependency {
                kind,
                state: DependencyState::Pending,
                required,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_is_latest_only_and_never_exceeds_sixty_hertz() {
        let mut buffer = ProgressBuffer::default();
        let mut published = 0;
        for ms in 0..1000 {
            buffer.pending = Some(Event::Progress {
                step: StepKind::CopyFiles,
                done: ms,
                total: 1000,
                detail: Detail::None,
            });
            if let Some(Event::Progress { done, .. }) = buffer.take_due(Duration::from_millis(ms)) {
                assert_eq!(done, ms);
                published += 1;
            }
        }
        assert_eq!(published, 58);
        assert!(buffer.pending.take().is_some()); // terminal update flushes the last value
        assert!(buffer.take_due(Duration::from_secs(2)).is_none());
    }
}
