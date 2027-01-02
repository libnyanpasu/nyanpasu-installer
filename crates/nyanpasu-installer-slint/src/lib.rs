//! Slint renderer over the installer session facade.
#[cfg(windows)]
mod dialog;
mod font;
mod language;
#[cfg(windows)]
mod logo;
mod platform;
#[cfg(windows)]
mod power;
mod render;
#[cfg(test)]
mod render_tests;
mod transfer;
mod ui {
    slint::include_modules!();
}

use i_slint_backend_winit::winit::event_loop::ActiveEventLoop;
use language::Language;
pub use language::system_language;
use nyanpasu_installer_core::{
    Action, Answer, InstallerClient, Maintenance, Scope, Screen, Snapshot,
};
use render::{View, render};
use slint::ComponentHandle;
use snafu::{ResultExt, Snafu};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// Frontend startup and event-loop failures. Installer failures remain in Snapshot.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Cannot initialize the software window backend"))]
    Backend { source: slint::PlatformError },
    #[snafu(display("Cannot create the installer window"))]
    Window { source: slint::PlatformError },
    #[snafu(display("Installer event loop failed"))]
    EventLoop { source: slint::PlatformError },
    #[snafu(display("Cannot start frontend bridge thread"))]
    Spawn { source: std::io::Error },
}

#[derive(Clone)]
enum WeakView {
    Installer(slint::Weak<ui::InstallerWindow>),
    Update(slint::Weak<ui::UpdateWindow>),
}
impl WeakView {
    fn invoke(&self, f: impl FnOnce(View) + Send + 'static) -> Result<(), slint::EventLoopError> {
        match self {
            Self::Installer(w) => w.upgrade_in_event_loop(move |w| f(View::Installer(w))),
            Self::Update(w) => w.upgrade_in_event_loop(move |w| f(View::Update(w))),
        }
    }
    fn error(&self, error: String) {
        let _ = self.invoke(move |view| {
            if let View::Installer(w) = view {
                w.global::<ui::ViewState>().set_interaction_error(
                    w.global::<ui::Texts>().invoke_action_error(error.into()),
                );
            }
        });
    }
}

type Call = Box<dyn FnOnce(&InstallerClient) -> Result<(), String> + Send>;
#[derive(Clone)]
struct Commands(mpsc::Sender<Call>);
impl Commands {
    fn send(
        &self,
        f: impl FnOnce(&InstallerClient) -> Result<(), nyanpasu_installer_core::session::Error>
        + Send
        + 'static,
    ) {
        let _ = self
            .0
            .send(Box::new(move |client| f(client).map_err(|e| e.to_string())));
    }
}

/// Run once on the main thread. Returns the exact session/elevated-child exit code.
/// Passive mode keeps the compact window even if initialization has already failed.
pub fn run(
    client: InstallerClient,
    mode: nyanpasu_installer_core::cli::UiMode,
) -> Result<i32, Error> {
    if client.snapshot().should_close {
        return Ok(client.snapshot().exit_code.unwrap_or(1));
    }
    // Centres the window once the event loop starts, before winit creates it.
    let opening = Rc::new(Cell::new(None::<Box<dyn FnOnce(&ActiveEventLoop)>>));
    // What redraws for a monitor with another scale; filled once the window
    // exists.
    let rescaled = Rc::new(RefCell::new(Vec::<Box<dyn Fn()>>::new()));
    let backdrop = platform::backdrop();
    let mica = backdrop == platform::Backdrop::Mica;
    platform::select_backend(
        mica,
        {
            let opening = opening.clone();
            move |event_loop| {
                if let Some(centre) = opening.take() {
                    centre(event_loop);
                }
            }
        },
        {
            let rescaled = rescaled.clone();
            move || {
                let rescaled = rescaled.clone();
                // Once Slint has taken the new scale.
                slint::Timer::single_shot(Duration::ZERO, move || {
                    for rescale in rescaled.borrow().iter() {
                        rescale();
                    }
                });
            }
        },
    )
    .context(BackendSnafu)?;
    let initial = client.snapshot();
    font::configure(Language::from_id(&initial.choices.language));
    let view = if mode == nyanpasu_installer_core::cli::UiMode::Passive {
        View::Update(ui::UpdateWindow::new().context(WindowSnafu)?)
    } else {
        View::Installer(ui::InstallerWindow::new().context(WindowSnafu)?)
    };
    opening.set(Some(match &view {
        View::Installer(w) => centre_on_resume(
            w,
            slint::LogicalSize::new(w.get_opening_width(), w.get_opening_height()),
        ),
        View::Update(w) => centre_on_resume(
            w,
            slint::LogicalSize::new(w.get_opening_width(), w.get_opening_height()),
        ),
    }));
    match &view {
        View::Installer(w) => {
            let state = w.global::<ui::ViewState>();
            state.set_monospace_font(nyanpasu_slint::monospace_font().into());
            state.set_wheel_lines(nyanpasu_slint::wheel_lines());
            state.set_backdrop(mica);
            compose_logo(w, &rescaled);
            show_shield(w, &rescaled);
        }
        View::Update(w) => w.global::<ui::ViewState>().set_backdrop(mica),
    }
    render(&view, &initial);
    let weak = match &view {
        View::Installer(w) => WeakView::Installer(w.as_weak()),
        View::Update(w) => WeakView::Update(w.as_weak()),
    };
    // Acrylic follows the power state for as long as the window lives; the
    // timer runs once the event loop has created the window.
    #[cfg(windows)]
    let _power = (backdrop == platform::Backdrop::Acrylic).then(|| {
        let follow = {
            let weak = weak.clone();
            move || {
                let _ = weak.invoke(|view| follow_power(&view));
            }
        };
        let initial = weak.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            let _ = initial.invoke(|view| follow_power(&view));
        });
        power::watch(follow)
    });
    let exit = Arc::new(AtomicI32::new(initial.exit_code.unwrap_or(1)));
    let revision = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<Call>();
    let commands = Commands(tx);
    let command_thread = {
        let client = client.clone();
        let weak = weak.clone();
        thread::Builder::new()
            .name("installer-ui-commands".into())
            .spawn(move || {
                for call in rx {
                    if let Err(error) = call(&client) {
                        weak.error(error);
                    }
                }
            })
            .context(SpawnSnafu)?
    };
    wire(&view, &commands);
    let updates = client.subscribe();
    let bridge = {
        let stop = stop.clone();
        let exit = exit.clone();
        thread::Builder::new()
            .name("installer-ui-updates".into())
            .spawn(move || {
                let mut start_requested = false;
                while !stop.load(Ordering::Acquire) {
                    let snapshot = match updates.recv_timeout(Duration::from_millis(100)) {
                        Ok(s) => s,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            let _ = slint::quit_event_loop();
                            break;
                        }
                    };
                    let should_start = snapshot.ready
                        && snapshot.actions.contains(&Action::Start)
                        && !start_requested;
                    if !matches!(snapshot.screen, Screen::Progress | Screen::PassiveProgress) {
                        start_requested = false;
                    }
                    let revision = revision.clone();
                    let exit = exit.clone();
                    if weak
                        .invoke(move |view| apply_update(view, snapshot, &revision, &exit))
                        .is_err()
                    {
                        break;
                    }
                    if should_start {
                        start_requested = true;
                        if let Err(error) = client.start() {
                            weak.error(error.to_string());
                        }
                    }
                }
            })
            .context(SpawnSnafu)?
    };
    let result = view
        .window()
        .show()
        .and_then(|()| slint::run_event_loop_until_quit());
    stop.store(true, Ordering::Release);
    let _ = view.window().hide();
    drop(view);
    drop(commands);
    bridge.join().expect("snapshot bridge panicked");
    command_thread
        .join()
        .expect("frontend command thread panicked");
    result.context(EventLoopSnafu)?;
    Ok(exit.load(Ordering::Acquire))
}

/// Lets DWM compose the finished page's logo where the page keeps it, and has
/// the page draw it still if composing fails.
#[cfg(windows)]
fn compose_logo(w: &ui::InstallerWindow, rescaled: &RefCell<Vec<Box<dyn Fn()>>>) {
    fn draw_still(w: &ui::InstallerWindow, logo: &logo::ComposedLogo) {
        let _ = logo.place(w.window(), None);
        w.global::<ui::ViewState>().set_logo_still(true);
    }
    let logo = Rc::new(logo::ComposedLogo::default());
    let weak = w.as_weak();
    let placed = logo.clone();
    w.global::<ui::ViewCallbacks>()
        .on_logo_placed(move |x, y, size, dark| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if w.global::<ui::ViewState>().get_logo_still() {
                return;
            }
            let slot = (size > 0.0).then_some(logo::Slot { x, y, size, dark });
            if placed.place(w.window(), slot).is_err() {
                draw_still(&w, &placed);
            }
        });
    let clicked = logo.clone();
    w.global::<ui::ViewCallbacks>()
        .on_logo_clicked(move || clicked.shake());
    let weak = w.as_weak();
    rescaled.borrow_mut().push(Box::new(move || {
        if let Some(w) = weak.upgrade()
            && logo.rescale(w.window()).is_err()
        {
            draw_still(&w, &logo);
        }
    }));
}

#[cfg(not(windows))]
fn compose_logo(w: &ui::InstallerWindow, _: &RefCell<Vec<Box<dyn Fn()>>>) {
    w.global::<ui::ViewState>().set_logo_still(true);
}

/// Gives the UAC shields Windows' icon at the window's scale once one is on
/// screen, and again for a new scale. Without it they keep their outline.
fn show_shield(w: &ui::InstallerWindow, rescaled: &RefCell<Vec<Box<dyn Fn()>>>) {
    // The size loaded, in physical pixels; 0 until a shield is shown.
    let loaded = Rc::new(Cell::new(0));
    let load = {
        let weak = w.as_weak();
        let loaded = loaded.clone();
        Rc::new(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let size = (16.0 * w.window().scale_factor()).round() as u32;
            if loaded.replace(size) != size
                && let Some(icon) = platform::shield_icon(size)
            {
                w.global::<ui::ViewState>().set_shield(icon);
            }
        })
    };
    let shown = load.clone();
    w.global::<ui::ViewCallbacks>()
        .on_shield_shown(move || shown());
    rescaled.borrow_mut().push(Box::new(move || {
        if loaded.get() != 0 {
            load();
        }
    }));
}

/// Draws acrylic unless the PC saves power; the base stays solid until the
/// accent is in place, so the window never shows through.
#[cfg(windows)]
fn follow_power(view: &View) {
    let (scheme, state) = match view {
        View::Installer(w) => (
            w.global::<ui::Palette>().get_color_scheme(),
            w.global::<ui::ViewState>(),
        ),
        View::Update(w) => (
            w.global::<ui::Palette>().get_color_scheme(),
            w.global::<ui::ViewState>(),
        ),
    };
    let on = !power::saving();
    let dark = scheme == slint::language::ColorScheme::Dark;
    let applied = platform::set_acrylic(view.window(), on, dark);
    state.set_backdrop(on && applied);
}

fn apply_update(view: View, s: Snapshot, revision: &AtomicU64, exit: &AtomicI32) {
    if s.revision <= revision.load(Ordering::Relaxed) {
        return;
    }
    revision.store(s.revision, Ordering::Relaxed);
    if let Some(code) = s.exit_code {
        exit.store(code, Ordering::Release);
    }
    render(&view, &s);
    if s.should_close {
        let _ = slint::quit_event_loop();
    } else if s.elevating {
        let _ = view.window().hide();
    } else {
        let _ = view.window().show();
    }
}

fn wire(view: &View, commands: &Commands) {
    let View::Installer(w) = view else {
        view.window()
            .on_close_requested(|| slint::CloseRequestResponse::KeepWindowShown);
        return;
    };
    macro_rules! bind {
        ($callback:ident, $method:ident) => {{
            let commands = commands.clone();
            w.global::<ui::ViewCallbacks>()
                .$callback(move || commands.send(InstallerClient::$method));
        }};
    }
    bind!(on_customize, customize);
    bind!(on_install, quick_install);
    let proceed_commands = commands.clone();
    let weak = w.as_weak();
    w.global::<ui::ViewCallbacks>().on_proceed(move || {
        if let Some(w) = weak.upgrade() {
            let directory = w
                .global::<ui::ViewState>()
                .get_can_directory()
                .then(|| w.global::<ui::ViewState>().get_install_dir());
            proceed_commands.send(move |client| {
                if let Some(path) = directory {
                    client.set_install_dir(path.as_str().into())?;
                }
                client.next()
            });
        }
    });
    bind!(on_uninstall, next);
    bind!(on_back, back);
    bind!(on_show_license, show_license);
    let commands_scope = commands.clone();
    let weak = w.as_weak();
    w.global::<ui::ViewCallbacks>()
        .on_scope_selected(move |all| {
            if let Some(w) = weak.upgrade() {
                let directory = w.global::<ui::ViewState>().get_install_dir();
                commands_scope.send(move |c| {
                    c.set_install_dir(directory.as_str().into())?;
                    c.select_scope(if all {
                        Scope::AllUsers
                    } else {
                        Scope::CurrentUser
                    })
                });
            }
        });
    let commands_dir = commands.clone();
    w.global::<ui::ViewCallbacks>()
        .on_directory_edited(move |path| {
            commands_dir.send(move |c| c.set_install_dir(path.as_str().into()))
        });
    let commands_maintenance = commands.clone();
    w.global::<ui::ViewCallbacks>()
        .on_maintenance_selected(move |value| {
            commands_maintenance.send(move |c| {
                c.choose_maintenance(match value {
                    1 => Maintenance::UninstallFirst,
                    2 => Maintenance::Uninstall,
                    _ => Maintenance::Overwrite,
                })
            })
        });
    macro_rules! choice {
        ($callback:ident, $method:ident) => {{
            let commands = commands.clone();
            w.global::<ui::ViewCallbacks>()
                .$callback(move |value| commands.send(move |c| c.$method(value)));
        }};
    }
    let options = commands.clone();
    w.global::<ui::ViewCallbacks>()
        .on_option_changed(move |id, on| options.send(move |c| c.set_option(id.to_string(), on)));
    choice!(on_launch_changed, set_launch_after);
    choice!(on_remove_changed, set_remove_data);
    let language_commands = commands.clone();
    let weak = w.as_weak();
    w.global::<ui::ViewCallbacks>()
        .on_language_selected(move |index| {
            if let Some(language) = u8::try_from(index).ok().and_then(Language::from_repr)
                && let Some(w) = weak.upgrade()
            {
                w.global::<ui::ViewState>()
                    .set_ui_font(font::select_language(language).into());
                language_commands.send(move |c| c.set_language(language.locale().into()));
            }
        });
    let weak = w.as_weak();
    let answers = commands.clone();
    w.global::<ui::ViewCallbacks>()
        .on_prompt_answered(move |yes| {
            if let Some(w) = weak.upgrade()
                && let Ok(id) = w.global::<ui::ViewState>().get_prompt_id().parse()
            {
                let privileged = w.global::<ui::ViewState>().get_prompt_privileged()
                    || w.global::<ui::ViewState>().get_prompt_vc_runtime();
                answers.send(move |c| {
                    c.answer(
                        id,
                        if yes {
                            if privileged {
                                Answer::Continue
                            } else {
                                Answer::Terminate
                            }
                        } else {
                            Answer::Cancel
                        },
                    )
                });
            }
        });
    let close = {
        let weak = w.as_weak();
        let commands = commands.clone();
        move || {
            if let Some(w) = weak.upgrade() {
                if w.global::<ui::ViewState>().get_can_finish() {
                    commands.send(InstallerClient::finish);
                } else if w.global::<ui::ViewState>().get_can_close() {
                    let _ = slint::quit_event_loop();
                } else if w.global::<ui::ViewState>().get_can_cancel() {
                    commands.send(InstallerClient::cancel);
                }
            }
        }
    };
    w.global::<ui::ViewCallbacks>().on_finish(close.clone());
    w.global::<ui::ViewCallbacks>().on_cancel(close.clone());
    w.window().on_close_requested(move || {
        close();
        slint::CloseRequestResponse::KeepWindowShown
    });
    let weak = w.as_weak();
    w.global::<ui::ViewCallbacks>().on_copy_details(move || {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        let text = format!(
            "{}\n{}\n{}\n{}",
            w.global::<ui::ViewState>().get_failure_title(),
            w.global::<ui::ViewState>().get_error_text(),
            w.global::<ui::ViewState>().get_log_path(),
            w.global::<ui::ViewState>().get_log_text()
        );
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => true,
            Err(error) => {
                w.global::<ui::ViewState>().set_interaction_error(
                    w.global::<ui::Texts>()
                        .invoke_action_error(error.to_string().into()),
                );
                false
            }
        }
    });
    #[cfg(windows)]
    {
        use i_slint_backend_winit::WinitWindowAccessor;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let weak = w.as_weak();
        let log_commands = commands.clone();
        w.global::<ui::ViewCallbacks>().on_show_log_file(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let path =
                std::path::PathBuf::from(w.global::<ui::ViewState>().get_log_path().as_str());
            let _ = log_commands.0.send(Box::new(move |_| {
                dialog::show_in_folder(&path).map_err(|e| e.to_string())
            }));
        });
        let weak = w.as_weak();
        let commands = commands.clone();
        w.global::<ui::ViewCallbacks>().on_browse(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            // From winit: Slint's own window handle needs the backend's
            // raw-window-handle feature, which this build leaves out.
            let owner = w.window().with_winit_window(|window| {
                match window.window_handle().map(|handle| handle.as_raw()) {
                    Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get()),
                    _ => None,
                }
            });
            let Some(Some(owner)) = owner else {
                return;
            };
            let _ = commands.0.send(Box::new(move |client| {
                if let Some(path) = dialog::pick_folder(owner).map_err(|e| e.to_string())? {
                    client.set_install_dir(path).map_err(|e| e.to_string())?;
                }
                Ok(())
            }));
        });
    }
}

fn centre_on_resume<C: ComponentHandle + 'static>(
    window: &C,
    size: slint::LogicalSize,
) -> Box<dyn FnOnce(&ActiveEventLoop)> {
    let weak = window.as_weak();
    Box::new(move |event_loop| {
        if let Some(window) = weak.upgrade() {
            nyanpasu_slint::centre(window.window(), size, event_loop);
        }
    })
}
