//! Localizable events and prompts; text is confined to technical diagnostics.

use crate::engine::Phase;

/// Built-in progress steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    StopApps,
    CopyFiles,
    Register,
    Shortcuts,
    RemoveFiles,
    Rollback,
    Dependencies,
}

/// Structured progress detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    Dependency {
        kind: DependencyKind,
        state: DependencyState,
    },
    None,
    Copying {
        file: String,
        done: u64,
        len: u64,
        index: usize,
        total: usize,
    },
    WaitingForApp {
        name: String,
    },
}

/// A worker update, coalesced by the session adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    StepStarted {
        step: StepKind,
    },
    FileStarted {
        file: String,
        len: u64,
    },
    FileExtracted {
        file: String,
        len: u64,
    },
    DownloadStarted {
        kind: DependencyKind,
    },
    Downloaded {
        kind: DependencyKind,
        len: u64,
    },
    Dependency {
        kind: DependencyKind,
        state: DependencyState,
    },
    RebootRequired,
    Phase(Phase),
    Progress {
        step: StepKind,
        done: u64,
        total: u64,
        detail: Detail,
    },
    Warning {
        phase: Phase,
        plugin: &'static str,
        technical: String,
    },
    UnknownOption(String),
    SystemTask {
        task: String,
        outcome: String,
    },
}

/// Event delivery and cooperative cancellation. No clock is needed in the engine.
pub trait Events {
    fn emit(&mut self, event: Event);
    fn cancelled(&self) -> bool;
}

/// Questions requiring a policy/user decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    VcRuntimeFailed,
    ProcessesRunning { names: Vec<String> },
    PrivilegedCleanupDeclined { items: Vec<String> },
}

/// Explicit permission to terminate the listed processes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Terminate,
    Continue,
    Cancel,
}

/// Interactive answers; passive/silent policy is applied before this port is called.
pub trait Prompter {
    fn ask(&mut self, prompt: Prompt) -> Answer;
}

/// Dependencies are enumerated structurally; order matches plugin execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::EnumIter)]
pub enum DependencyKind {
    WebView2,
    VcRuntime,
}
/// Raw dependency observations; presentation belongs to the frontend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DependencyState {
    Pending,
    Checking,
    Satisfied { version: Option<String> },
    Downloading { done: u64, total: Option<u64> },
    Verifying,
    Installing,
    Installed { version: Option<String> },
    Failed,
    Continued,
}
impl DependencyState {
    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Satisfied { .. } | Self::Installed { .. } | Self::Failed | Self::Continued
        )
    }
}
/// One child of the Dependencies step, including the payload-derived VC minimum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub kind: DependencyKind,
    pub state: DependencyState,
    pub required: Option<String>,
}
