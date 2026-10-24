//! Software-rendered winit backend, window placement as in clash-nyanpasu's
//! crash reporter, and the Mica backdrop.

use i_slint_backend_winit::{
    Backend, CustomApplicationHandler, EventResult, winit::event_loop::ActiveEventLoop,
};
use slint::{LogicalSize, PhysicalPosition, PlatformError};

/// Makes the software-rendered winit backend the process's Slint platform.
/// `on_resumed` runs when the event loop starts, before winit creates the
/// shown windows. With `backdrop`, windows ask Windows to draw Mica behind
/// them. Call once, on the main thread, before creating the window.
pub(crate) fn select_backend(
    backdrop: bool,
    on_resumed: impl FnMut(&ActiveEventLoop) + 'static,
) -> Result<(), PlatformError> {
    let backend = Backend::builder()
        .with_renderer_name("software")
        .with_window_attributes_hook(move |attributes| {
            #[cfg(windows)]
            if backdrop {
                use i_slint_backend_winit::winit::platform::windows::{
                    BackdropType, WindowAttributesExtWindows,
                };
                return attributes.with_system_backdrop(BackdropType::MainWindow);
            }
            let _ = backdrop;
            attributes
        })
        .with_custom_application_handler(Box::new(OnResumed(on_resumed)))
        .build()?;
    slint::platform::set_platform(Box::new(backend))
        .map_err(|error| PlatformError::from(error.to_string()))
}

struct OnResumed<F>(F);

impl<F: FnMut(&ActiveEventLoop)> CustomApplicationHandler for OnResumed<F> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) -> EventResult {
        (self.0)(event_loop);
        EventResult::Propagate
    }
}

/// Places a window of `size` in the middle of the primary monitor. Before
/// winit creates the window, Slint keeps the position for its creation, so
/// the window opens there instead of where the system puts new windows.
pub(crate) fn centre(window: &slint::Window, size: LogicalSize, event_loop: &ActiveEventLoop) {
    let Some(monitor) = event_loop
        .primary_monitor()
        .or_else(|| event_loop.available_monitors().next())
    else {
        return;
    };
    let size = size.to_physical(monitor.scale_factor() as f32);
    let (origin, area) = (monitor.position(), monitor.size());
    window.set_position(PhysicalPosition::new(
        origin.x + (area.width as i32 - size.width as i32) / 2,
        origin.y + (area.height as i32 - size.height as i32) / 2,
    ));
}

/// Whether Windows draws Mica behind a transparent window. The window shows
/// through wherever Windows draws no backdrop, so this must be false before
/// Windows 11 22H2 (build 22621) and in high contrast, which has none.
#[cfg(windows)]
pub(crate) fn backdrop_supported() -> bool {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            System::SystemInformation::OSVERSIONINFOW,
            UI::{
                Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
                WindowsAndMessaging::{
                    SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
                },
            },
        },
    };
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // RtlGetVersion reports the real build regardless of the manifest.
    if unsafe { RtlGetVersion(&mut version) }.is_err() || version.dwBuildNumber < 22621 {
        return false;
    }
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some(std::ptr::from_mut(&mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
}

#[cfg(not(windows))]
pub(crate) fn backdrop_supported() -> bool {
    false
}
