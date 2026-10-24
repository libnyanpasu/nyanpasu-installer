//! Software-rendered winit backend and window placement, as in clash-nyanpasu's
//! crash reporter.

use i_slint_backend_winit::{
    Backend, CustomApplicationHandler, EventResult, winit::event_loop::ActiveEventLoop,
};
use slint::{LogicalSize, PhysicalPosition, PlatformError};

/// Makes the software-rendered winit backend the process's Slint platform.
/// `on_resumed` runs when the event loop starts, before winit creates the
/// shown windows. Call once, on the main thread, before creating the window.
pub(crate) fn select_backend(
    on_resumed: impl FnMut(&ActiveEventLoop) + 'static,
) -> Result<(), PlatformError> {
    let backend = Backend::builder()
        .with_renderer_name("software")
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
