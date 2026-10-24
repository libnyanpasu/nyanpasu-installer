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
    WebView2,
    VcRuntime,
}

/// Structured progress detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    InstallingVcRuntime,
    None,
    Copying {
        file: String,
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
