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

#[cfg(feature = "comp")]
mod comp;

slint::include_modules!();

const DEFAULT_RENDERER: &str = if cfg!(feature = "skia-opengl") {
    "skia-opengl"
} else if cfg!(feature = "skia") {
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
    let no_redirection_bitmap = args.iter().any(|a| a == "--no-redirection-bitmap");
    let backend = Backend::builder()
        .with_renderer_name(renderer)
        .with_window_attributes_hook(move |attributes| {
            let attributes = attributes.with_no_redirection_bitmap(no_redirection_bitmap);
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
    #[cfg(feature = "comp")]
    let _logo = compose_logo(&window, animated, !args.iter().any(|a| a == "--comp-hardware"));
    window.run()
}

/// Hands the logo to DWM once the window exists (the winit window appears with the event loop).
#[cfg(feature = "comp")]
fn compose_logo(window: &RenderWindow, animated: bool, warp: bool) -> comp::Slot {
    use i_slint_backend_winit::WinitWindowAccessor;
    use i_slint_backend_winit::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let slot = comp::Slot::default();
    if !animated {
        return slot;
    }
    window.set_composition(true);
    let clicked = slot.clone();
    window.on_logo_clicked(move || {
        if let Some(logo) = clicked.borrow().as_ref() {
            let _ = logo.shake();
        }
    });
    let weak = window.as_weak();
    let filled = slot.clone();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(5), move || {
        let Some(window) = weak.upgrade() else { return };
        if filled.borrow().is_some() {
            return;
        }
        let hwnd = window.window().with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
            _ => None,
        });
        let Some(Some(hwnd)) = hwnd else { return };
        let scale = window.window().scale_factor();
        match comp::Logo::new(
            hwnd,
            window.get_logo_x() * scale,
            window.get_logo_y() * scale,
            window.get_logo_size() * scale,
            scale,
            warp,
        ) {
            Ok(logo) => *filled.borrow_mut() = Some(logo),
            Err(e) => eprintln!("composition: {e}"),
        }
    });
    std::mem::forget(timer);
    slot
}
