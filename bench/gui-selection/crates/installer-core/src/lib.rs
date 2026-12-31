//! GUI-independent installer logic shared by every PoC.
//!
//! Each PoC only implements its pages and forwards [`install::Event`]s to its UI thread, so the
//! measured UI code is comparable across frameworks.

pub mod cli;
pub mod dialog;
pub mod elevation;
pub mod install;
pub mod payload;
pub mod text;
pub mod wizard;

/// Brand banner color. The benchmark detects the first painted frame by finding this exact color
/// inside the client area, so every PoC paints a solid banner with it at the top of the window.
pub const BRAND_RGB: (u8, u8, u8) = (0x0F, 0x6C, 0xBD);

/// Logical banner height in DIPs.
pub const BANNER_HEIGHT: f32 = 48.0;

/// Logical client size in DIPs.
pub const WINDOW_SIZE: (f32, f32) = (640.0, 480.0);

pub use strum::VariantArray;

/// Wizard pages shared by all PoCs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::VariantArray)]
pub enum Page {
    Welcome,
    Options,
    Progress,
    Finish,
}

/// Installation scope chosen on the options page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    CurrentUser,
    AllUsers,
}

pub fn default_install_dir(scope: Scope) -> std::path::PathBuf {
    let base = match scope {
        Scope::CurrentUser => std::env::var_os("LOCALAPPDATA").map(|p| {
            let mut p = std::path::PathBuf::from(p);
            p.push("Programs");
            p
        }),
        Scope::AllUsers => std::env::var_os("ProgramFiles").map(std::path::PathBuf::from),
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("Clash Nyanpasu PoC")
}
