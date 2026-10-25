//! Software-rendered winit backend, window placement as in clash-nyanpasu's
//! crash reporter, and the Mica or acrylic backdrop.

use i_slint_backend_winit::{
    Backend, CustomApplicationHandler, EventResult,
    winit::{self, event::WindowEvent, event_loop::ActiveEventLoop, window::WindowId},
};
use slint::{LogicalSize, PhysicalPosition, PlatformError};

/// Makes the software-rendered winit backend the process's Slint platform.
/// `on_resumed` runs when the event loop starts, before winit creates the
/// shown windows; `on_rescaled` runs when a window's scale factor changes,
/// before Slint sees the change. With `mica`, windows ask Windows to draw Mica
/// behind them. Call once, on the main thread, before creating the window.
pub(crate) fn select_backend(
    mica: bool,
    on_resumed: impl FnMut(&ActiveEventLoop) + 'static,
    on_rescaled: impl FnMut() + 'static,
) -> Result<(), PlatformError> {
    let backend = Backend::builder()
        .with_renderer_name("software")
        // Every animated frame is the whole window on the CPU; past 60 a second
        // a fast display mostly costs a core (vendor/slint, patch 0003).
        .with_max_frame_rate(60)
        .with_window_attributes_hook(move |attributes| {
            #[cfg(windows)]
            if mica {
                use i_slint_backend_winit::winit::platform::windows::{
                    BackdropType, WindowAttributesExtWindows,
                };
                return attributes.with_system_backdrop(BackdropType::MainWindow);
            }
            let _ = mica;
            attributes
        })
        .with_custom_application_handler(Box::new(Handler {
            on_resumed,
            on_rescaled,
        }))
        .build()?;
    slint::platform::set_platform(Box::new(backend))
        .map_err(|error| PlatformError::from(error.to_string()))
}

struct Handler<R, S> {
    on_resumed: R,
    on_rescaled: S,
}

impl<R: FnMut(&ActiveEventLoop), S: FnMut()> CustomApplicationHandler for Handler<R, S> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) -> EventResult {
        (self.on_resumed)(event_loop);
        EventResult::Propagate
    }

    fn window_event(
        &mut self,
        _: &ActiveEventLoop,
        _: WindowId,
        _: Option<&winit::window::Window>,
        _: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        if let WindowEvent::ScaleFactorChanged { .. } = event {
            (self.on_rescaled)();
        }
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

/// Lines a wheel notch scrolls (Mouse settings), or -1 for a screen at a time.
#[cfg(windows)]
pub(crate) fn wheel_lines() -> i32 {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut lines = 3u32;
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some(std::ptr::from_mut(&mut lines).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    match (read, lines) {
        (Err(_), _) => 3,
        // WHEEL_PAGESCROLL
        (Ok(()), u32::MAX) => -1,
        (Ok(()), lines) => i32::try_from(lines).unwrap_or(3),
    }
}

#[cfg(not(windows))]
pub(crate) fn wheel_lines() -> i32 {
    3
}

/// Windows' UAC shield (SIID_SHIELD) as `size` square pixels, picked from the
/// icon's own sizes rather than scaled from another.
#[cfg(windows)]
pub(crate) fn shield_icon(size: u32) -> Option<slint::Image> {
    use windows::{
        Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
                GetDIBits, HBITMAP, ReleaseDC,
            },
            UI::{
                Shell::{
                    SHDefExtractIconW, SHGSI_ICONLOCATION, SHGetStockIconInfo, SHSTOCKICONINFO,
                    SIID_SHIELD,
                },
                WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO},
            },
        },
        core::PCWSTR,
    };
    let mut stock = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICONLOCATION, &mut stock) }.ok()?;
    let mut icon = HICON::default();
    unsafe {
        SHDefExtractIconW(
            PCWSTR(stock.szPath.as_ptr()),
            stock.iIcon,
            0,
            Some(&mut icon),
            None,
            size,
        )
    }
    .ok()
    .ok()?;
    let mut info = ICONINFO::default();
    let read = unsafe { GetIconInfo(icon, &mut info) };
    let bits = |bitmap: HBITMAP| -> Option<Vec<u8>> {
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                // Top-down rows.
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let screen = unsafe { GetDC(None) };
        let lines = unsafe {
            GetDIBits(
                screen,
                bitmap,
                0,
                size,
                Some(pixels.as_mut_ptr().cast()),
                &mut header,
                DIB_RGB_COLORS,
            )
        };
        unsafe { ReleaseDC(None, screen) };
        (lines == size as i32).then_some(pixels)
    };
    let pixels = read.ok().and_then(|()| bits(info.hbmColor));
    unsafe {
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DestroyIcon(icon);
    }
    let mut pixels = pixels?;
    // A shield without alpha would come out invisible; Windows' has it.
    if pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        return None;
    }
    // GDI's BGRA, straight alpha, to Slint's RGBA.
    pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .for_each(|p| p.swap(0, 2));
    let buffer =
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&pixels, size, size);
    Some(slint::Image::from_rgba8(buffer))
}

#[cfg(not(windows))]
pub(crate) fn shield_icon(_: u32) -> Option<slint::Image> {
    None
}

/// What Windows draws behind the window's transparent base. The window shows
/// through wherever Windows draws nothing, so the base turns solid without one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Backdrop {
    /// High contrast, transparency effects off, or Windows before 1803.
    None,
    /// Windows 11 22H2 (build 22621) and later. DWM falls back to a solid
    /// colour itself, e.g. for an inactive window or with energy saver on.
    Mica,
    /// Earlier builds, through the undocumented accent policy. It blurs live,
    /// so the installer turns it off on battery or with a saver on.
    Acrylic,
}

#[cfg(windows)]
pub(crate) fn backdrop() -> Backdrop {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            System::{
                Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
                SystemInformation::OSVERSIONINFOW,
            },
            UI::{
                Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
                WindowsAndMessaging::{
                    SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
                },
            },
        },
        core::w,
    };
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
    if read.is_err() || contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
        return Backdrop::None;
    }
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // RtlGetVersion reports the real build regardless of the manifest.
    if unsafe { RtlGetVersion(&mut version) }.is_err() {
        return Backdrop::None;
    }
    if version.dwBuildNumber >= 22621 {
        return Backdrop::Mica;
    }
    // DWM honours this switch for Mica but not for the accent policy.
    let mut transparency = 1u32;
    let mut size = size_of::<u32>() as u32;
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut transparency).cast()),
            Some(&mut size),
        )
    };
    if version.dwBuildNumber >= 17134 && transparency != 0 {
        Backdrop::Acrylic
    } else {
        Backdrop::None
    }
}

#[cfg(not(windows))]
pub(crate) fn backdrop() -> Backdrop {
    Backdrop::None
}

/// Turns the acrylic accent on or off behind a shown window and reports
/// whether Windows took it. The tint is the solid base at 80%, so text over
/// it keeps the solid base's contrast.
#[cfg(windows)]
pub(crate) fn set_acrylic(window: &slint::Window, on: bool, dark: bool) -> bool {
    use i_slint_backend_winit::WinitWindowAccessor;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::{
        Win32::{
            Foundation::HWND,
            System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        },
        core::{BOOL, s, w},
    };
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        // AABBGGRR
        gradient: u32,
        animation: u32,
    }
    #[repr(C)]
    struct CompositionData {
        attribute: u32,
        data: *mut std::ffi::c_void,
        size: usize,
    }
    type SetWindowCompositionAttribute =
        unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    // Undocumented, so not in user32's import library.
    let Some(set) = (unsafe {
        GetModuleHandleW(w!("user32.dll"))
            .ok()
            .and_then(|user32| GetProcAddress(user32, s!("SetWindowCompositionAttribute")))
    }) else {
        return false;
    };
    let set: SetWindowCompositionAttribute = unsafe { std::mem::transmute(set) };
    window
        .with_winit_window(|window| {
            let Ok(handle) = window.window_handle() else {
                return false;
            };
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return false;
            };
            let mut policy = AccentPolicy {
                state: if on {
                    ACCENT_ENABLE_ACRYLICBLURBEHIND
                } else {
                    ACCENT_DISABLED
                },
                flags: 2,
                gradient: if dark { 0xcc20_2020 } else { 0xccf3_f3f3 },
                animation: 0,
            };
            let mut data = CompositionData {
                attribute: WCA_ACCENT_POLICY,
                data: std::ptr::from_mut(&mut policy).cast(),
                size: size_of::<AccentPolicy>(),
            };
            unsafe { set(HWND(handle.hwnd.get() as _), &mut data) }.as_bool()
        })
        .unwrap_or(false)
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn windows_gives_its_shield_at_each_scale() {
        for size in [16, 24, 32] {
            let icon = super::shield_icon(size).expect("SIID_SHIELD");
            assert_eq!((icon.size().width, icon.size().height), (size, size));
            let pixels = icon.to_rgba8().expect("pixels");
            assert!(pixels.as_slice().iter().any(|p| p.a > 0));
        }
    }
}
