//! Window observation: top-level window shown (`EVENT_OBJECT_SHOW`) and first painted frame
//! (brand sentinel color on screen inside the client area).

use std::cell::RefCell;

use installer_core::BRAND_RGB;
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, POINT, RECT},
        Graphics::Gdi::{
            ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, GetPixel, ReleaseDC, SelectObject,
        },
        Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            WindowsAndMessaging::{
                DispatchMessageW, EVENT_OBJECT_SHOW, GA_ROOT, GWL_STYLE, GetAncestor,
                GetClientRect, GetWindowLongW, GetWindowThreadProcessId, IsWindowVisible, MSG,
                MsgWaitForMultipleObjects, OBJID_WINDOW, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
                TranslateMessage, WINEVENT_OUTOFCONTEXT, WS_CAPTION,
            },
        },
    },
    core::PWSTR,
};

use crate::clock;

/// Which process's windows count.
#[derive(Clone)]
pub enum Target {
    Pid(u32),
    /// Executable file name, case-insensitive (the process is started by someone else).
    ImageName(String),
}

struct HookState {
    target: Target,
    shown: Option<(HWND, i64)>,
}

thread_local! {
    static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

fn image_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(process);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_ascii_lowercase)
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let now = clock::now();
    if id_object != OBJID_WINDOW.0 {
        return;
    }
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd
            || GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0
        {
            return;
        }
    }
    HOOK.with(|state| {
        let mut state = state.borrow_mut();
        let Some(state) = state.as_mut() else { return };
        if state.shown.is_some() {
            return;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let matches = match &state.target {
            Target::Pid(target) => *target == pid,
            Target::ImageName(name) => image_name(pid).as_deref() == Some(name.as_str()),
        };
        if matches {
            state.shown = Some((hwnd, now));
        }
    });
}

/// RAII registration of the show hook on the current thread.
pub struct ShowHook(HWINEVENTHOOK);

impl ShowHook {
    pub fn install(target: Target) -> Self {
        HOOK.with(|state| {
            *state.borrow_mut() = Some(HookState {
                target,
                shown: None,
            })
        });
        let pid = match &HOOK.with(|s| s.borrow().as_ref().map(|s| s.target.clone())) {
            Some(Target::Pid(pid)) => *pid,
            _ => 0,
        };
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(on_show),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        Self(hook)
    }

    pub fn shown(&self) -> Option<(HWND, i64)> {
        HOOK.with(|state| state.borrow().as_ref().and_then(|s| s.shown))
    }
}

impl Drop for ShowHook {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
        HOOK.with(|state| *state.borrow_mut() = None);
    }
}

/// Pumps this thread's messages (delivering hook callbacks) for at most `timeout_ms`, returning
/// early if `handle` becomes signaled.
pub fn pump(timeout_ms: u32, handle: Option<HANDLE>) -> bool {
    unsafe {
        let handles: Vec<HANDLE> = handle.into_iter().collect();
        let result = MsgWaitForMultipleObjects(Some(&handles), false, timeout_ms, QS_ALLINPUT);
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        !handles.is_empty() && result.0 == 0
    }
}

fn is_brand(color: u32) -> bool {
    let (r, g, b) = (
        (color & 0xFF) as i32,
        ((color >> 8) & 0xFF) as i32,
        ((color >> 16) & 0xFF) as i32,
    );
    (r - i32::from(BRAND_RGB.0)).abs() <= 3
        && (g - i32::from(BRAND_RGB.1)).abs() <= 3
        && (b - i32::from(BRAND_RGB.2)).abs() <= 3
}

/// How the sentinel is read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// The window's own composed content (`PrintWindow` + `PW_RENDERFULLCONTENT`); unaffected by
    /// the window-open animation and by overlapping windows.
    Content,
    /// The pixel on screen, i.e. what the user sees, including the open animation.
    Screen,
}

pub fn sentinel_painted(hwnd: HWND, probe: Probe) -> bool {
    match probe {
        Probe::Content => content_painted(hwnd),
        Probe::Screen => screen_painted(hwnd),
    }
}

const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

fn content_painted(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        // A 16x16 target clips the capture to the banner's top-left corner.
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, 16, 16);
        ReleaseDC(None, screen);
        let old = SelectObject(dc, bitmap.into());
        let printed = PrintWindow(
            hwnd,
            dc,
            PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT.0),
        )
        .as_bool();
        let painted = printed && is_brand(GetPixel(dc, 12, 12).0);
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        painted
    }
}

/// Probes both banner ends on screen so a topmost overlay on one side does not hide the frame.
fn screen_painted(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_err() || client.right < 40 {
            return false;
        }
        let screen = GetDC(None);
        let painted = [12, client.right - 12].into_iter().any(|x| {
            let mut point = POINT { x, y: 12 };
            let _ = ClientToScreen(hwnd, &mut point);
            is_brand(GetPixel(screen, point.x, point.y).0)
        });
        ReleaseDC(None, screen);
        painted
    }
}
