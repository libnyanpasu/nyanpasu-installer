#![windows_subsystem = "windows"]

//! The installer's finish page and its animated logo on one Slint renderer,
//! chosen at build time by feature. See docs/benchmark/gui-report.md §11.
//!
//! Arguments: `--renderer NAME` overrides the feature's renderer (for example
//! `skia-opengl` or `skia-software` in the `skia` build), `--static` stops the
//! logo, `--no-mica` draws the solid base instead of Mica.

use i_slint_backend_winit::{
    Backend,
    winit::platform::windows::{BackdropType, WindowAttributesExtWindows},
};
use slint::ComponentHandle;

slint::include_modules!();

const DEFAULT_RENDERER: &str = if cfg!(feature = "skia") {
    "skia"
} else if cfg!(feature = "femtovg-wgpu") {
    "femtovg-wgpu"
} else if cfg!(feature = "femtovg") {
    "femtovg"
} else if cfg!(feature = "vello") {
    "vello"
} else {
    "software"
};

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let renderer = args
        .iter()
        .position(|a| a == "--renderer")
        .and_then(|i| args.get(i + 1))
        .map_or(DEFAULT_RENDERER, String::as_str)
        .to_owned();
    let mica = !args.iter().any(|a| a == "--no-mica");
    let animated = !args.iter().any(|a| a == "--static");
    let backend = Backend::builder()
        .with_renderer_name(renderer)
        .with_window_attributes_hook(move |attributes| {
            if mica {
                attributes.with_system_backdrop(BackdropType::MainWindow)
            } else {
                attributes
            }
        })
        .build()?;
    slint::platform::set_platform(Box::new(backend))
        .map_err(|e| slint::PlatformError::from(e.to_string()))?;
    let window = RenderWindow::new()?;
    window.set_mica(mica);
    window.set_animated(animated);
    window.on_finish(|| {
        let _ = slint::quit_event_loop();
    });
    window.run()
}
