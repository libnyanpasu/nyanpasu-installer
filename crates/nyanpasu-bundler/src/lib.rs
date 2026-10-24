//! Offline packing of prebuilt Tauri applications and installer stubs.

pub mod collect;
pub mod config;
pub mod marker;
pub mod pack;
pub mod resources;
pub mod sign;

pub use pack::{PackArgs, PackOutput, WebView2Source, pack};

pub mod vc_runtime;
