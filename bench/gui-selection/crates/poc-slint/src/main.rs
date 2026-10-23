#![windows_subsystem = "windows"]

//! Installer PoC on Slint with the software renderer.

use std::cell::RefCell;

use installer_core::{
    Page, Scope,
    cli::Args,
    dialog,
    install::Event,
    text,
    wizard::{Effect, Wizard},
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;

slint::slint! {
    import { Button, CheckBox, LineEdit, ProgressIndicator, RadioGroup } from "std-widgets.slint";

    export component InstallerWindow inherits Window {
        in property <string> window-title;
        in property <int> page; // 0 welcome, 1 options, 2 progress, 3 finish
        in property <bool> update-mode;
        in property <string> heading;
        in property <string> body;
        in property <string> version;
        in property <string> primary-label;
        in property <string> cancel-label;
        in property <string> dir-label;
        in property <string> browse-label;
        in property <string> back-label;
        in property <string> scope-label;
        in property <string> scope-user-label;
        in property <string> scope-all-label;
        in property <string> desktop-label;
        in property <string> autostart-label;
        in property <string> launch-label;
        in property <string> error;
        in property <float> progress;
        in property <string> detail;
        in-out property <string> target;
        in-out property <int> scope-index;
        in-out property <bool> desktop;
        in-out property <bool> autostart;
        in-out property <bool> launch;

        callback primary();
        callback back();
        callback cancel();
        callback browse();
        callback scope-selected(int);
        callback target-edited(string);

        title: window-title;
        width: 640px;
        height: 480px;

        Rectangle {
            x: 0; y: 0; width: parent.width; height: 48px;
            background: #0F6CBD;
            Text {
                x: 32px; height: parent.height;
                text: "Clash Nyanpasu";
                color: white;
                font-size: 18px;
                font-weight: 700;
                vertical-alignment: center;
            }
        }

        VerticalLayout {
            x: 32px; y: 64px; width: parent.width - 64px; height: 340px;
            spacing: 8px;
            alignment: start;

            if page != 1: Text { text: heading; font-size: 20px; font-weight: 600; }
            if page == 0: Text { text: version; }
            if page == 0 || page == 3: Text { text: body; wrap: word-wrap; }
            if page == 1: VerticalLayout {
                spacing: 8px;
                Text { text: dir-label; }
                HorizontalLayout {
                    spacing: 12px;
                    LineEdit {
                        text <=> target;
                        edited(value) => { root.target-edited(value); }
                    }
                    Button { text: browse-label; width: 96px; clicked => { root.browse(); } }
                }
                Text { text: scope-label; }
                RadioGroup {
                    selected(value) => { root.scope-selected(value == scope-all-label ? 1 : 0); }
                    RadioButton { text: scope-user-label; checked: scope-index == 0; }
                    RadioButton { text: scope-all-label; checked: scope-index == 1; }
                }
                CheckBox { text: desktop-label; checked <=> desktop; }
                CheckBox { text: autostart-label; checked <=> autostart; }
                Text { text: error; color: #c42b1c; wrap: word-wrap; }
            }
            if page == 2: VerticalLayout {
                spacing: 12px;
                ProgressIndicator { progress: progress; height: 8px; }
                Text { text: detail; wrap: word-wrap; }
            }
            if page == 3: CheckBox { text: launch-label; checked <=> launch; }
        }

        HorizontalLayout {
            x: 32px; y: parent.height - 56px; width: parent.width - 64px; height: 32px;
            spacing: 8px;
            alignment: end;
            if page == 1: Button { text: back-label; width: 96px; clicked => { root.back(); } }
            if page != 2: Button { text: primary-label; width: 96px; primary: true; clicked => { root.primary(); } }
            if page != 3 && !update-mode: Button { text: cancel-label; width: 96px; clicked => { root.cancel(); } }
        }
    }
}

thread_local! {
    static WIZARD: RefCell<Option<Wizard>> = const { RefCell::new(None) };
}

fn with_wizard<R>(f: impl FnOnce(&mut Wizard) -> R) -> R {
    WIZARD.with(|w| f(w.borrow_mut().as_mut().expect("wizard initialized")))
}

fn sync(ui: &InstallerWindow, w: &Wizard) {
    ui.set_page(match w.page {
        Page::Welcome => 0,
        Page::Options => 1,
        Page::Progress => 2,
        Page::Finish => 3,
    });
    ui.set_heading(
        match w.page {
            Page::Welcome => text::WELCOME_TITLE,
            Page::Options => "",
            Page::Progress => w.progress_title(),
            Page::Finish => text::FINISH_TITLE,
        }
        .into(),
    );
    ui.set_body(
        if w.page == Page::Finish {
            text::FINISH_BODY
        } else {
            text::WELCOME_BODY
        }
        .into(),
    );
    ui.set_primary_label(
        match w.page {
            Page::Options => text::INSTALL,
            Page::Finish => text::FINISH,
            _ => text::NEXT,
        }
        .into(),
    );
    ui.set_cancel_label(
        if w.failed() {
            text::FINISH
        } else {
            text::CANCEL
        }
        .into(),
    );
    if ui.get_target() != w.target.as_str() {
        ui.set_target(w.target.as_str().into());
    }
    ui.set_scope_index(if w.scope == Scope::AllUsers { 1 } else { 0 });
    ui.set_desktop(w.desktop_shortcut);
    ui.set_autostart(w.autostart);
    ui.set_launch(w.launch_after);
    ui.set_error(w.error.clone().unwrap_or_default().into());
    ui.set_progress(w.fraction());
    ui.set_detail(w.progress_detail().into());
}

/// Copies two-way bound checkbox values back into the wizard before a transition.
fn read_back(ui: &InstallerWindow, w: &mut Wizard) {
    w.desktop_shortcut = ui.get_desktop();
    w.autostart = ui.get_autostart();
    w.launch_after = ui.get_launch();
}

fn apply(ui: &InstallerWindow, effect: Effect) {
    if effect == Effect::Exit {
        let _ = ui.hide();
        let _ = slint::quit_event_loop();
    }
}

fn event_sink(ui: &InstallerWindow) -> impl Fn(Event) + Send + 'static {
    let weak = ui.as_weak();
    move |event| {
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let effect = with_wizard(|w| {
                let effect = w.handle(event);
                sync(&ui, w);
                effect
            });
            apply(&ui, effect);
        });
    }
}

fn hwnd(ui: &InstallerWindow) -> isize {
    match ui
        .window()
        .window_handle()
        .window_handle()
        .map(|h| h.as_raw())
    {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = InstallerWindow::new()?;
    ui.set_window_title(text::WINDOW_TITLE.into());
    ui.set_version(text::VERSION.into());
    ui.set_dir_label(text::INSTALL_DIR.into());
    ui.set_browse_label(text::BROWSE.into());
    ui.set_back_label(text::BACK.into());
    ui.set_scope_label(text::SCOPE.into());
    ui.set_scope_user_label(text::SCOPE_CURRENT_USER.into());
    ui.set_scope_all_label(text::SCOPE_ALL_USERS.into());
    ui.set_desktop_label(text::DESKTOP_SHORTCUT.into());
    ui.set_autostart_label(text::AUTOSTART.into());
    ui.set_launch_label(text::LAUNCH.into());
    let args = Args::from_env();
    ui.set_update_mode(args.update);
    WIZARD.with(|w| *w.borrow_mut() = Some(Wizard::new(args)));
    with_wizard(|w| {
        w.start_if_needed(event_sink(&ui));
        sync(&ui, w);
    });

    let weak = ui.as_weak();
    ui.on_primary(move || {
        let ui = weak.unwrap();
        let effect = with_wizard(|w| {
            read_back(&ui, w);
            let effect = match w.page {
                Page::Welcome => {
                    w.next();
                    Effect::None
                }
                Page::Options => w.install(event_sink(&ui)),
                Page::Finish => w.finish(),
                Page::Progress => Effect::None,
            };
            sync(&ui, w);
            effect
        });
        apply(&ui, effect);
    });
    let weak = ui.as_weak();
    ui.on_back(move || {
        let ui = weak.unwrap();
        with_wizard(|w| {
            read_back(&ui, w);
            w.back();
            sync(&ui, w);
        });
    });
    let weak = ui.as_weak();
    ui.on_cancel(move || {
        let ui = weak.unwrap();
        let effect = with_wizard(|w| w.cancel());
        apply(&ui, effect);
    });
    let weak = ui.as_weak();
    ui.on_browse(move || {
        let ui = weak.unwrap();
        if let Some(path) = dialog::pick_folder(hwnd(&ui)) {
            with_wizard(|w| {
                w.target = path.display().to_string();
                sync(&ui, w);
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_scope_selected(move |index| {
        let ui = weak.unwrap();
        with_wizard(|w| {
            read_back(&ui, w);
            w.set_scope(if index == 1 {
                Scope::AllUsers
            } else {
                Scope::CurrentUser
            });
            sync(&ui, w);
        });
    });
    ui.on_target_edited(|value| with_wizard(|w| w.target = value.into()));

    ui.run()
}
