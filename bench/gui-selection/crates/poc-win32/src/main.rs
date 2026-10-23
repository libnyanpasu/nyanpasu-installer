#![windows_subsystem = "windows"]

//! Installer PoC on raw Win32: USER32 windows, ComCtl32 v6 controls and GDI painting.

use std::cell::{Cell, RefCell};

use installer_core::{
    BANNER_HEIGHT, BRAND_RGB, Page, Scope, WINDOW_SIZE,
    cli::Args,
    dialog,
    install::Event,
    text,
    wizard::{Effect, Wizard},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, COLOR_BTNFACE, CreateFontIndirectW, CreateSolidBrush, DT_SINGLELINE,
            DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_BOLD, FW_SEMIBOLD, FillRect, HBRUSH,
            HFONT, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
                InitCommonControlsEx, PBM_SETPOS, PBM_SETRANGE32, PBS_SMOOTH, PROGRESS_CLASSW,
            },
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi},
            WindowsAndMessaging::{
                BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON,
                BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CREATESTRUCTW, CW_USEDEFAULT, CreateWindowExW,
                DefWindowProcW, DestroyWindow, DispatchMessageW, EN_CHANGE, ES_AUTOHSCROLL,
                GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW,
                GetWindowTextW, HMENU, IDC_ARROW, IsDialogMessageW, LoadCursorW, MSG,
                NONCLIENTMETRICSW, PostMessageW, PostQuitMessage, RegisterClassExW,
                SPI_GETNONCLIENTMETRICS, SW_HIDE, SW_SHOW, SWP_NOMOVE, SWP_NOZORDER, SendMessageW,
                SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY,
                WM_DPICHANGED, WM_NCCREATE, WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION,
                WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_CONTROLPARENT, WS_GROUP, WS_MINIMIZEBOX,
                WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

const WM_INSTALL_EVENT: u32 = WM_APP + 1;

#[derive(Clone, Copy)]
#[repr(u16)]
enum Id {
    Title = 100,
    Version,
    Body,
    DirLabel,
    DirEdit,
    Browse,
    ScopeLabel,
    ScopeUser,
    ScopeAll,
    Desktop,
    Autostart,
    Error,
    Bar,
    Detail,
    Launch,
    Back,
    Next,
    Cancel,
}

/// Paint resources read by WM_PAINT. Kept outside the app cell because modal loops (the folder
/// picker) repaint while the app state is borrowed.
#[derive(Clone, Copy)]
struct PaintResources {
    dpi: u32,
    brand: HBRUSH,
    banner_font: HFONT,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static PAINT: Cell<Option<PaintResources>> = const { Cell::new(None) };
}

struct App {
    hwnd: HWND,
    wizard: Wizard,
    font: HFONT,
    title_font: HFONT,
    /// Suppresses EN_CHANGE while the edit text is set programmatically.
    syncing: bool,
}

struct ControlSpec {
    id: Id,
    class: PCWSTR,
    text: &'static str,
    style: WINDOW_STYLE,
    /// Logical x, y, width, height.
    rect: (i32, i32, i32, i32),
    pages: &'static [Page],
}

const ALL: &[Page] = &[Page::Welcome, Page::Options, Page::Progress, Page::Finish];
const BUTTON: PCWSTR = w!("BUTTON");
const STATIC: PCWSTR = w!("STATIC");
const EDIT: PCWSTR = w!("EDIT");

fn specs() -> [ControlSpec; 18] {
    let check = WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP;
    let push = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
    let spec = |id, class, text, style, rect, pages| ControlSpec {
        id,
        class,
        text,
        style,
        rect,
        pages,
    };
    [
        spec(
            Id::Title,
            STATIC,
            "",
            WINDOW_STYLE(0),
            (32, 64, 576, 36),
            ALL,
        ),
        spec(
            Id::Version,
            STATIC,
            text::VERSION,
            WINDOW_STYLE(0),
            (32, 104, 576, 22),
            &[Page::Welcome],
        ),
        spec(
            Id::Body,
            STATIC,
            "",
            WINDOW_STYLE(0),
            (32, 136, 576, 80),
            &[Page::Welcome, Page::Finish],
        ),
        spec(
            Id::DirLabel,
            STATIC,
            text::INSTALL_DIR,
            WINDOW_STYLE(0),
            (32, 108, 576, 22),
            &[Page::Options],
        ),
        spec(
            Id::DirEdit,
            EDIT,
            "",
            WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_TABSTOP,
            (32, 132, 468, 28),
            &[Page::Options],
        ),
        spec(
            Id::Browse,
            BUTTON,
            text::BROWSE,
            push,
            (512, 131, 96, 30),
            &[Page::Options],
        ),
        spec(
            Id::ScopeLabel,
            STATIC,
            text::SCOPE,
            WINDOW_STYLE(0),
            (32, 176, 576, 22),
            &[Page::Options],
        ),
        spec(
            Id::ScopeUser,
            BUTTON,
            text::SCOPE_CURRENT_USER,
            WINDOW_STYLE(BS_AUTORADIOBUTTON as u32) | WS_TABSTOP | WS_GROUP,
            (32, 200, 576, 24),
            &[Page::Options],
        ),
        spec(
            Id::ScopeAll,
            BUTTON,
            text::SCOPE_ALL_USERS,
            WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            (32, 226, 576, 24),
            &[Page::Options],
        ),
        spec(
            Id::Desktop,
            BUTTON,
            text::DESKTOP_SHORTCUT,
            check | WS_GROUP,
            (32, 264, 576, 24),
            &[Page::Options],
        ),
        spec(
            Id::Autostart,
            BUTTON,
            text::AUTOSTART,
            check,
            (32, 290, 576, 24),
            &[Page::Options],
        ),
        spec(
            Id::Error,
            STATIC,
            "",
            WINDOW_STYLE(0),
            (32, 324, 576, 44),
            &[Page::Options],
        ),
        spec(
            Id::Bar,
            PROGRESS_CLASSW,
            "",
            WINDOW_STYLE(PBS_SMOOTH),
            (32, 128, 576, 20),
            &[Page::Progress],
        ),
        spec(
            Id::Detail,
            STATIC,
            "",
            WINDOW_STYLE(0),
            (32, 158, 576, 44),
            &[Page::Progress],
        ),
        spec(
            Id::Launch,
            BUTTON,
            text::LAUNCH,
            check,
            (32, 184, 576, 24),
            &[Page::Finish],
        ),
        spec(
            Id::Back,
            BUTTON,
            text::BACK,
            push,
            (304, 424, 96, 32),
            &[Page::Options],
        ),
        spec(
            Id::Next,
            BUTTON,
            text::NEXT,
            WINDOW_STYLE(BS_DEFPUSHBUTTON as u32) | WS_TABSTOP,
            (408, 424, 96, 32),
            &[Page::Welcome, Page::Options, Page::Finish],
        ),
        spec(
            Id::Cancel,
            BUTTON,
            text::CANCEL,
            push,
            (512, 424, 96, 32),
            &[Page::Welcome, Page::Options, Page::Progress],
        ),
    ]
}

fn scale(value: i32, dpi: u32) -> i32 {
    value * dpi as i32 / 96
}

fn item(hwnd: HWND, id: Id) -> HWND {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), id as i32)
            .unwrap_or_default()
    }
}

fn set_text(hwnd: HWND, id: Id, value: &str) {
    unsafe {
        let _ = SetWindowTextW(item(hwnd, id), &HSTRING::from(value));
    }
}

fn set_check(hwnd: HWND, id: Id, checked: bool) {
    unsafe {
        SendMessageW(
            item(hwnd, id),
            BM_SETCHECK,
            Some(WPARAM(usize::from(checked))),
            None,
        );
    }
}

fn is_checked(hwnd: HWND, id: Id) -> bool {
    unsafe { SendMessageW(item(hwnd, id), BM_GETCHECK, None, None).0 == 1 }
}

fn window_text(control: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(control) as usize + 1];
        let len = GetWindowTextW(control, &mut buf);
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn create_fonts(dpi: u32) -> (HFONT, HFONT, HFONT) {
    unsafe {
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        let _ = SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some(std::ptr::from_mut(&mut metrics).cast()),
            0,
            dpi,
        );
        let body = metrics.lfMessageFont;
        let mut title = body;
        title.lfHeight = body.lfHeight * 3 / 2;
        title.lfWeight = FW_SEMIBOLD.0 as i32;
        let mut banner = body;
        banner.lfHeight = body.lfHeight * 4 / 3;
        banner.lfWeight = FW_BOLD.0 as i32;
        (
            CreateFontIndirectW(&body),
            CreateFontIndirectW(&title),
            CreateFontIndirectW(&banner),
        )
    }
}

impl App {
    fn create_controls(&self) {
        let instance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        for spec in specs() {
            let ex_style = if spec.id as u16 == Id::DirEdit as u16 {
                WS_EX_CLIENTEDGE
            } else {
                WINDOW_EX_STYLE(0)
            };
            unsafe {
                let _ = CreateWindowExW(
                    ex_style,
                    spec.class,
                    &HSTRING::from(spec.text),
                    WS_CHILD | spec.style,
                    0,
                    0,
                    0,
                    0,
                    Some(self.hwnd),
                    Some(HMENU(spec.id as usize as _)),
                    Some(instance.into()),
                    None,
                );
            }
        }
        unsafe {
            SendMessageW(
                item(self.hwnd, Id::Bar),
                PBM_SETRANGE32,
                Some(WPARAM(0)),
                Some(LPARAM(1000)),
            );
        }
    }

    /// Positions every control and applies fonts for the current DPI.
    fn layout(&self, dpi: u32) {
        for spec in specs() {
            let (x, y, w, h) = spec.rect;
            let control = item(self.hwnd, spec.id);
            let font = if spec.id as u16 == Id::Title as u16 {
                self.title_font
            } else {
                self.font
            };
            unsafe {
                let _ = SetWindowPos(
                    control,
                    None,
                    scale(x, dpi),
                    scale(y, dpi),
                    scale(w, dpi),
                    scale(h, dpi),
                    SWP_NOZORDER,
                );
                SendMessageW(
                    control,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
    }

    /// Pushes wizard state into the controls.
    fn sync(&mut self) {
        let hwnd = self.hwnd;
        let page = self.wizard.page;
        let update = self.wizard.is_update();
        for spec in specs() {
            let mut visible = spec.pages.contains(&page);
            if update && matches!(spec.id, Id::Cancel) {
                visible = false;
            }
            unsafe {
                let _ = ShowWindow(item(hwnd, spec.id), if visible { SW_SHOW } else { SW_HIDE });
            }
        }
        let title = match page {
            Page::Welcome => text::WELCOME_TITLE,
            Page::Options => "",
            Page::Progress => self.wizard.progress_title(),
            Page::Finish => text::FINISH_TITLE,
        };
        set_text(hwnd, Id::Title, title);
        set_text(
            hwnd,
            Id::Body,
            if page == Page::Finish {
                text::FINISH_BODY
            } else {
                text::WELCOME_BODY
            },
        );
        let next = match page {
            Page::Options => text::INSTALL,
            Page::Finish => text::FINISH,
            _ => text::NEXT,
        };
        set_text(hwnd, Id::Next, next);
        let edit = item(hwnd, Id::DirEdit);
        if window_text(edit) != self.wizard.target {
            self.syncing = true;
            set_text(hwnd, Id::DirEdit, &self.wizard.target);
            self.syncing = false;
        }
        set_check(hwnd, Id::ScopeUser, self.wizard.scope == Scope::CurrentUser);
        set_check(hwnd, Id::ScopeAll, self.wizard.scope == Scope::AllUsers);
        set_check(hwnd, Id::Desktop, self.wizard.desktop_shortcut);
        set_check(hwnd, Id::Autostart, self.wizard.autostart);
        set_check(hwnd, Id::Launch, self.wizard.launch_after);
        set_text(
            hwnd,
            Id::Error,
            self.wizard.error.as_deref().unwrap_or_default(),
        );
        self.sync_progress();
    }

    fn sync_progress(&self) {
        unsafe {
            let position = (self.wizard.fraction() * 1000.0) as usize;
            SendMessageW(
                item(self.hwnd, Id::Bar),
                PBM_SETPOS,
                Some(WPARAM(position)),
                None,
            );
        }
        set_text(self.hwnd, Id::Detail, &self.wizard.progress_detail());
        if self.wizard.failed() {
            set_text(self.hwnd, Id::Cancel, text::FINISH);
        }
    }
}

/// Sends worker events to the UI thread as boxed pointers in WM_INSTALL_EVENT.
fn event_sink(hwnd: HWND) -> impl Fn(Event) + Send + 'static {
    let hwnd = hwnd.0 as isize;
    move |event| unsafe {
        let event = Box::into_raw(Box::new(event));
        if PostMessageW(
            Some(HWND(hwnd as _)),
            WM_INSTALL_EVENT,
            WPARAM(0),
            LPARAM(event as isize),
        )
        .is_err()
        {
            drop(Box::from_raw(event));
        }
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| {
        app.try_borrow_mut()
            .ok()
            .and_then(|mut app| app.as_mut().map(f))
    })
}

fn apply(hwnd: HWND, effect: Effect) {
    if effect == Effect::Exit {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn on_command(hwnd: HWND, id: u16, code: u16) {
    if id == Id::Browse as u16 {
        if let Some(path) = dialog::pick_folder(hwnd.0 as isize) {
            with_app(|app| {
                app.wizard.target = path.display().to_string();
                app.sync();
            });
        }
        return;
    }
    let effect = with_app(|app| {
        let effect = match id {
            x if x == Id::Next as u16 => match app.wizard.page {
                Page::Welcome => {
                    app.wizard.next();
                    Effect::None
                }
                Page::Options => app.wizard.install(event_sink(hwnd)),
                Page::Finish => app.wizard.finish(),
                Page::Progress => Effect::None,
            },
            x if x == Id::Back as u16 => {
                app.wizard.back();
                Effect::None
            }
            x if x == Id::Cancel as u16 => app.wizard.cancel(),
            x if x == Id::ScopeUser as u16 && code == BN_CLICKED as u16 => {
                app.wizard.set_scope(Scope::CurrentUser);
                Effect::None
            }
            x if x == Id::ScopeAll as u16 && code == BN_CLICKED as u16 => {
                app.wizard.set_scope(Scope::AllUsers);
                Effect::None
            }
            x if x == Id::Desktop as u16 => {
                app.wizard.desktop_shortcut = is_checked(hwnd, Id::Desktop);
                Effect::None
            }
            x if x == Id::Autostart as u16 => {
                app.wizard.autostart = is_checked(hwnd, Id::Autostart);
                Effect::None
            }
            x if x == Id::Launch as u16 => {
                app.wizard.launch_after = is_checked(hwnd, Id::Launch);
                Effect::None
            }
            x if x == Id::DirEdit as u16 && code == EN_CHANGE as u16 => {
                if !app.syncing {
                    app.wizard.target = window_text(item(hwnd, Id::DirEdit));
                }
                return Effect::None;
            }
            _ => return Effect::None,
        };
        app.sync();
        effect
    });
    apply(hwnd, effect.unwrap_or(Effect::None));
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if let Some(res) = PAINT.get() {
            let mut client = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
            let mut banner = RECT {
                bottom: scale(BANNER_HEIGHT as i32, res.dpi),
                ..client
            };
            FillRect(hdc, &banner, res.brand);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00FF_FFFF));
            let old = SelectObject(hdc, res.banner_font.into());
            banner.left = scale(32, res.dpi);
            let mut label: Vec<u16> = text::BANNER.encode_utf16().collect();
            DrawTextW(hdc, &mut label, &mut banner, DT_SINGLELINE | DT_VCENTER);
            SelectObject(hdc, old);
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn resize_for_dpi(hwnd: HWND, dpi: u32) {
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: scale(WINDOW_SIZE.0 as i32, dpi),
        bottom: scale(WINDOW_SIZE.1 as i32, dpi),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE(0), dpi);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER,
        );
    }
}

fn apply_dpi(dpi: u32) {
    let (font, title_font, banner_font) = create_fonts(dpi);
    let old = PAINT.replace(Some(PaintResources {
        dpi,
        brand: PAINT.get().map(|p| p.brand).unwrap_or_else(|| unsafe {
            CreateSolidBrush(COLORREF(
                u32::from(BRAND_RGB.0) | u32::from(BRAND_RGB.1) << 8 | u32::from(BRAND_RGB.2) << 16,
            ))
        }),
        banner_font,
    }));
    if let Some(old) = old {
        unsafe {
            let _ = DeleteObject(old.banner_font.into());
        }
    }
    with_app(|app| {
        let previous = [app.font, app.title_font];
        app.font = font;
        app.title_font = title_font;
        app.layout(dpi);
        for f in previous {
            if !f.is_invalid() {
                unsafe {
                    let _ = DeleteObject(f.into());
                }
            }
        }
    });
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCREATE => {
                let create = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            WM_CREATE => {
                let args = Box::from_raw(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Args);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let app = App {
                    hwnd,
                    wizard: Wizard::new(*args),
                    font: HFONT::default(),
                    title_font: HFONT::default(),
                    syncing: false,
                };
                app.create_controls();
                APP.with(|cell| *cell.borrow_mut() = Some(app));
                let dpi = GetDpiForWindow(hwnd);
                apply_dpi(dpi);
                resize_for_dpi(hwnd, dpi);
                with_app(|app| {
                    app.wizard.start_if_needed(event_sink(hwnd));
                    app.sync();
                });
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER,
                );
                apply_dpi(u32::from((wparam.0 & 0xFFFF) as u16));
                return LRESULT(0);
            }
            WM_PAINT => {
                paint(hwnd);
                return LRESULT(0);
            }
            WM_COMMAND => {
                on_command(hwnd, (wparam.0 & 0xFFFF) as u16, (wparam.0 >> 16) as u16);
                return LRESULT(0);
            }
            WM_INSTALL_EVENT => {
                let event = *Box::from_raw(lparam.0 as *mut Event);
                let effect = with_app(|app| {
                    let page = app.wizard.page;
                    let effect = app.wizard.handle(event);
                    if app.wizard.page == page {
                        app.sync_progress();
                    } else {
                        app.sync();
                    }
                    effect
                });
                apply(hwnd, effect.unwrap_or(Effect::None));
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn main() {
    let args = Args::from_env();
    unsafe {
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES,
        });
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as _),
            lpszClassName: w!("NyanpasuInstallerPoc"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            w!("NyanpasuInstallerPoc"),
            &HSTRING::from(text::WINDOW_TITLE),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance.into()),
            Some(Box::into_raw(Box::new(args)).cast()),
        )
        .expect("create main window");
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
