#![windows_subsystem = "windows"]

//! The installer's finish page and its animated logo on one Slint renderer,
//! chosen at build time by feature. See docs/benchmark/gui-report.md §11.
//!
//! Arguments: `--renderer NAME` overrides the feature's renderer (for example
//! `skia-opengl` or `skia-software` in the `skia` build), `--static` stops the
//! logo, `--no-mica` draws the solid base instead of Mica. `--scroll FILE` shows the
//! installer's license page with FILE instead and scrolls it with the mouse wheel
//! (`--mode`: 0 TextEdit, 1 Text in a ScrollView, 2 ListView of paragraphs, 3 TextInput in a ScrollView,
//! 4 ListView of wrapped lines, 5 the same and 6 Text in a ScrollView, both stepping three lines a
//! wheel notch as Scintilla does, 7 the progress page's spinner). `--drag` drags the scroll bar
//! instead of turning the wheel; `--manual` leaves both to the user and the window open.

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
    if let Some(file) = args.iter().position(|a| a == "--scroll").and_then(|i| args.get(i + 1)) {
        return scroll(file, &args, mica);
    }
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

/// The license page, scrolled down by one wheel notch every 100 ms for 6 s, as WM_MOUSEWHEEL
/// posted to the window itself (the desktop's input is left alone), then closed.
fn scroll(file: &str, args: &[String], mica: bool) -> Result<(), slint::PlatformError> {
    use i_slint_backend_winit::WinitWindowAccessor;
    use i_slint_backend_winit::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::time::{Duration, Instant};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_MOUSEWHEEL: u32 = 0x020A;

    let text = std::fs::read_to_string(file).map_err(|e| slint::PlatformError::from(e.to_string()))?;
    let mode = args.iter().position(|a| a == "--mode").and_then(|i| args.get(i + 1)).and_then(|m| m.parse().ok()).unwrap_or(0);
    let window = ScrollWindow::new()?;
    window.set_mica(mica);
    window.set_mode(mode);
    window.set_font_family("Cascadia Mono".into());
    let paragraphs: Vec<slint::SharedString> = text.split("

").map(Into::into).collect();
    window.set_paragraphs(std::rc::Rc::new(slint::VecModel::from(paragraphs)).into());
    let source = text.clone();
    let lines = std::rc::Rc::new(slint::VecModel::<slint::SharedString>::default());
    window.set_lines(lines.clone().into());
    window.on_wrap(move |columns| lines.set_vec(wrap(&source, columns.max(1) as usize)));
    window.set_text(text.into());
    if args.iter().any(|a| a == "--manual") {
        return window.run();
    }
    let drag = args.iter().any(|a| a == "--drag");
    let weak = window.as_weak();
    let started = Instant::now();
    let tick = std::cell::Cell::new(0u32);
    let timer = slint::Timer::default();
    let interval = Duration::from_millis(if drag { 4 } else { 100 });
    timer.start(slint::TimerMode::Repeated, interval, move || {
        let Some(window) = weak.upgrade() else { return };
        let elapsed = started.elapsed();
        if elapsed < Duration::from_secs(1) {
            return;
        }
        if elapsed > Duration::from_secs(7) {
            let _ = slint::quit_event_loop();
            return;
        }
        let hwnd = window.window().with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
            _ => None,
        });
        let Some(Some(hwnd)) = hwnd else { return };
        let scale = window.window().scale_factor();
        if drag {
            // Holds the scroll bar's thumb and moves it a pixel every tick, down and back.
            const WM_LBUTTONDOWN: u32 = 0x0201;
            const MK_LBUTTON: usize = 1;
            let n = tick.get();
            tick.set(n + 1);
            let offset = (n % 600) as f32;
            let y = 70.0 + if offset < 300.0 { offset } else { 600.0 - offset };
            let point = (((y * scale) as isize) << 16) | (619.0 * scale) as isize;
            unsafe {
                if n == 0 {
                    PostMessageW(hwnd, WM_MOUSEMOVE, 0, point);
                    PostMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, point);
                } else {
                    PostMessageW(hwnd, WM_MOUSEMOVE, MK_LBUTTON, point);
                }
            }
            return;
        }
        if window.get_mode() == 7 {
            return;
        }
        let (x, y) = ((320.0 * scale) as isize, (300.0 * scale) as isize);
        unsafe {
            PostMessageW(hwnd, WM_MOUSEMOVE, 0, (y << 16) | x);
            PostMessageW(hwnd, WM_MOUSEWHEEL, (-120i16 as u16 as usize) << 16, 0);
        }
    });
    window.run()
}

/// `text`'s lines broken at spaces to fit `columns` characters, or within a word longer than that.
fn wrap(text: &str, columns: usize) -> Vec<slint::SharedString> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim_end();
        loop {
            if rest.chars().count() <= columns {
                out.push(rest.into());
                break;
            }
            let limit = rest.char_indices().nth(columns).map_or(rest.len(), |(i, _)| i);
            let cut = rest[..limit].rfind(' ').filter(|&i| i > 0).unwrap_or(limit);
            out.push(rest[..cut].into());
            rest = rest[cut..].trim_start();
        }
    }
    out
}
