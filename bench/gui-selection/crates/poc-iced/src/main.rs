#![windows_subsystem = "windows"]

//! Installer PoC on Iced. The `gpu` feature uses wgpu with tiny-skia fallback; `soft` uses
//! tiny-skia only.

use std::path::PathBuf;

use iced::{
    Color, Element, Font, Length, Task,
    font::Weight,
    futures::channel::mpsc,
    widget::{button, checkbox, column, container, progress_bar, radio, row, text, text_input},
    window,
};
use installer_core::{
    BANNER_HEIGHT, BRAND_RGB, Page, Scope, WINDOW_SIZE,
    cli::Args,
    dialog,
    install::Event,
    text as t,
    wizard::{Effect, Wizard},
};
use raw_window_handle::RawWindowHandle;

#[derive(Clone, Debug)]
enum Message {
    Primary,
    Back,
    Cancel,
    Browse,
    Browsed(Option<PathBuf>),
    Scope(Scope),
    Target(String),
    Desktop(bool),
    Autostart(bool),
    Launch(bool),
    Install(Event),
}

/// Starts or resumes the job and turns its events into a message stream.
fn start(
    wizard: &mut Wizard,
    f: impl FnOnce(&mut Wizard, Box<dyn Fn(Event) + Send>) -> Effect,
) -> Task<Message> {
    let (tx, rx) = mpsc::unbounded();
    let effect = f(
        wizard,
        Box::new(move |e| {
            let _ = tx.unbounded_send(e);
        }),
    );
    match effect {
        Effect::Exit => iced::exit(),
        Effect::None => Task::run(rx, Message::Install),
    }
}

fn boot(args: Args) -> (Wizard, Task<Message>) {
    let mut wizard = Wizard::new(args);
    let task = start(&mut wizard, |w, sink| {
        w.start_if_needed(sink);
        Effect::None
    });
    (wizard, task)
}

fn update(w: &mut Wizard, message: Message) -> Task<Message> {
    let effect = match message {
        Message::Primary => match w.page {
            Page::Welcome => {
                w.next();
                Effect::None
            }
            Page::Options => return start(w, |w, sink| w.install(sink)),
            Page::Finish => w.finish(),
            Page::Progress => Effect::None,
        },
        Message::Back => {
            w.back();
            Effect::None
        }
        Message::Cancel => w.cancel(),
        Message::Browse => {
            return window::latest().then(|id| match id {
                Some(id) => window::run(id, |handle| {
                    let hwnd = match handle.window_handle().map(|h| h.as_raw()) {
                        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                        _ => 0,
                    };
                    dialog::pick_folder(hwnd)
                })
                .map(Message::Browsed),
                None => Task::none(),
            });
        }
        Message::Browsed(path) => {
            if let Some(path) = path {
                w.target = path.display().to_string();
            }
            Effect::None
        }
        Message::Scope(scope) => {
            w.set_scope(scope);
            Effect::None
        }
        Message::Target(value) => {
            w.target = value;
            Effect::None
        }
        Message::Desktop(v) => {
            w.desktop_shortcut = v;
            Effect::None
        }
        Message::Autostart(v) => {
            w.autostart = v;
            Effect::None
        }
        Message::Launch(v) => {
            w.launch_after = v;
            Effect::None
        }
        Message::Install(event) => w.handle(event),
    };
    match effect {
        Effect::Exit => iced::exit(),
        Effect::None => Task::none(),
    }
}

fn banner<'a>() -> Element<'a, Message> {
    container(text(t::BANNER).size(18).color(Color::WHITE).font(Font {
        weight: Weight::Bold,
        ..Font::DEFAULT
    }))
    .padding([0, 32])
    .width(Length::Fill)
    .height(BANNER_HEIGHT)
    .center_y(BANNER_HEIGHT)
    .style(|_| container::Style {
        background: Some(Color::from_rgb8(BRAND_RGB.0, BRAND_RGB.1, BRAND_RGB.2).into()),
        ..Default::default()
    })
    .into()
}

fn heading(value: &str) -> Element<'_, Message> {
    text(value)
        .size(20)
        .font(Font {
            weight: Weight::Semibold,
            ..Font::DEFAULT
        })
        .into()
}

fn view(w: &Wizard) -> Element<'_, Message> {
    let content: Element<'_, Message> = match w.page {
        Page::Welcome => column![
            heading(t::WELCOME_TITLE),
            text(t::VERSION),
            text(t::WELCOME_BODY)
        ]
        .spacing(8)
        .into(),
        Page::Options => column![
            text(t::INSTALL_DIR),
            row![
                text_input("", &w.target)
                    .on_input(Message::Target)
                    .width(Length::Fill),
                button(t::BROWSE).on_press(Message::Browse).width(96),
            ]
            .spacing(12),
            text(t::SCOPE),
            radio(
                t::SCOPE_CURRENT_USER,
                Scope::CurrentUser,
                Some(w.scope),
                Message::Scope
            ),
            radio(
                t::SCOPE_ALL_USERS,
                Scope::AllUsers,
                Some(w.scope),
                Message::Scope
            ),
            checkbox(w.desktop_shortcut)
                .label(t::DESKTOP_SHORTCUT)
                .on_toggle(Message::Desktop),
            checkbox(w.autostart)
                .label(t::AUTOSTART)
                .on_toggle(Message::Autostart),
            text(w.error.clone().unwrap_or_default()).color(Color::from_rgb8(0xC4, 0x2B, 0x1C)),
        ]
        .spacing(8)
        .into(),
        Page::Progress => column![
            heading(w.progress_title()),
            progress_bar(0.0..=1.0, w.fraction()).girth(8),
            text(w.progress_detail()),
        ]
        .spacing(12)
        .into(),
        Page::Finish => column![
            heading(t::FINISH_TITLE),
            text(t::FINISH_BODY),
            checkbox(w.launch_after)
                .label(t::LAUNCH)
                .on_toggle(Message::Launch),
        ]
        .spacing(8)
        .into(),
    };

    let mut buttons = row![].spacing(8);
    if w.page == Page::Options {
        buttons = buttons.push(button(t::BACK).on_press(Message::Back).width(96));
    }
    if w.page != Page::Progress {
        let label = match w.page {
            Page::Options => t::INSTALL,
            Page::Finish => t::FINISH,
            _ => t::NEXT,
        };
        buttons = buttons.push(button(label).on_press(Message::Primary).width(96));
    }
    if w.page != Page::Finish && !w.is_update() {
        let label = if w.failed() { t::FINISH } else { t::CANCEL };
        buttons = buttons.push(
            button(label)
                .style(button::secondary)
                .on_press(Message::Cancel)
                .width(96),
        );
    }

    column![
        banner(),
        container(content).padding([16, 32]).height(Length::Fill),
        container(buttons)
            .padding([24, 32])
            .align_right(Length::Fill),
    ]
    .into()
}

fn main() -> iced::Result {
    let args = Args::from_env();
    iced::application(move || boot(args.clone()), update, view)
        .title(t::WINDOW_TITLE)
        .window_size(WINDOW_SIZE)
        .resizable(false)
        .run()
}
