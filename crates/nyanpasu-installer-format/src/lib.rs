//! Payload and install manifest formats shared by the installer and the bundler.

pub mod manifest;
pub mod payload;
pub mod placeholder;
pub mod record;
pub mod uninstaller;
pub mod vc_runtime;

pub use manifest::{
    Entry, EntryKind, InstallManifest, InstallMode, InstallerOptions, WebView2Mode,
};
pub use payload::{PayloadReader, Progress, write_payload};
pub use placeholder::Placeholder;
pub use record::{InstallRecord, KnownNsisFileSet};
