//! Portable installer policy. All effects are supplied by the composition root.
//!
//! `model` is the boundary to the payload format; no Windows or GUI dependency is
//! needed to drive the wizard, lifecycle, or transaction with in-memory ports.

pub mod cli;
pub mod detect;
pub mod engine;
pub mod events;
pub mod integration;
pub mod model;
pub mod options;
pub mod payload;
pub mod plugins;
pub mod session;
pub mod transaction;
pub mod wizard;

pub use session::{InstallerClient, Session, Snapshot, run_headless};
#[cfg(windows)]
pub mod windows;

pub use detect::VersionRelation;
pub use engine::Phase;
pub use events::{
    Answer, Dependency, DependencyKind, DependencyState, Detail, Event, Prompt, StepKind,
};
pub use model::{Choices, Maintenance, Scope};
pub use session::{Failure, LogLine, PendingPrompt, PrimaryAction, Step, StepState, Update};
pub use wizard::{Action, FailureKind, Screen};

pub mod system_state;

pub mod vc_runtime;

pub mod download;
