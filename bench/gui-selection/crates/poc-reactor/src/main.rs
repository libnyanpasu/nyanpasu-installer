#![windows_subsystem = "windows"]

//! Installer PoC on windows-reactor (WinUI 3, self-contained Windows App SDK).

use std::sync::{
    Arc, Mutex,
    mpsc::{Receiver, channel},
};

use installer_core::{
    BANNER_HEIGHT, BRAND_RGB, Page, Scope, WINDOW_SIZE,
    cli::Args,
    dialog,
    install::Event,
    text as t,
    wizard::{Effect, Wizard},
};
use windows_reactor::*;

#[derive(Clone, Debug)]
enum Message {
    Primary,
    Back,
    Cancel,
    Browse,
    Scope(Scope),
    Target(String),
    Desktop(bool),
    Autostart(bool),
    Launch(bool),
    /// One worker event; `None` once the worker has hung up.
    Install(Option<Event>),
}

struct Installer {
    wizard: Wizard,
    /// Worker events. Reactor senders are UI-thread only, so a background task receives one event
    /// at a time and is re-armed after each delivery.
    events: Option<Arc<Mutex<Receiver<Event>>>>,
}

impl Installer {
    fn start(
        &mut self,
        context: &ComponentContext<Self>,
        f: impl FnOnce(&mut Wizard, Box<dyn Fn(Event) + Send>) -> Effect,
    ) -> Effect {
        let (tx, rx) = channel();
        let effect = f(
            &mut self.wizard,
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        );
        self.events = Some(Arc::new(Mutex::new(rx)));
        self.receive_next(context);
        effect
    }

    fn receive_next(&self, context: &ComponentContext<Self>) {
        if let Some(events) = self.events.clone() {
            context.spawn_background(move |_| {
                Message::Install(events.lock().expect("event receiver").recv().ok())
            });
        }
    }
}

impl Component for Installer {
    type Input = ();
    type Message = Message;

    fn create(_input: &(), context: &ComponentContext<Self>) -> Self {
        let mut installer = Self {
            wizard: Wizard::new(Args::from_env()),
            events: None,
        };
        if installer.wizard.page == Page::Progress {
            let _ = installer.start(context, |w, sink| {
                w.start_if_needed(sink);
                Effect::None
            });
        }
        installer
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        let w = &mut self.wizard;
        let effect = match message {
            Message::Primary => match w.page {
                Page::Welcome => {
                    w.next();
                    Effect::None
                }
                Page::Options => self.start(context, |w, sink| w.install(sink)),
                Page::Finish => w.finish(),
                Page::Progress => Effect::None,
            },
            Message::Back => {
                w.back();
                Effect::None
            }
            Message::Cancel => w.cancel(),
            Message::Browse => {
                if let Some(path) = dialog::pick_folder(dialog::active_window()) {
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
            Message::Install(Some(event)) => {
                let effect = w.handle(event);
                self.receive_next(context);
                effect
            }
            Message::Install(None) => {
                self.events = None;
                Effect::None
            }
        };
        if effect == Effect::Exit {
            let _ = context.window().request_close();
        }
    }

    fn view(&self, _input: &(), context: &mut ViewContext<Self>) -> View {
        let w = &self.wizard;
        context.window_title(t::WINDOW_TITLE);
        let (width, height) = (f64::from(WINDOW_SIZE.0), f64::from(WINDOW_SIZE.1));
        context.window_visuals(WindowVisuals::new().client_size(width, height).constraints(
            WindowConstraints {
                min_width: Some(width),
                min_height: Some(height),
                max_width: Some(width),
                max_height: Some(height),
            },
        ));

        let banner = Border::new()
            .background(Color::rgb(BRAND_RGB.0, BRAND_RGB.1, BRAND_RGB.2))
            .height(f64::from(BANNER_HEIGHT))
            .padding(Thickness::xy(32.0, 0.0))
            .content(
                TextBlock::new()
                    .text(t::BANNER)
                    .font_size(18.0)
                    .font_weight(FontWeight::BOLD)
                    .foreground(Color::rgb(255, 255, 255))
                    .vertical_alignment(VerticalAlignment::Center),
            );
        let heading = |value: &str| {
            TextBlock::new()
                .text(value)
                .font_size(20.0)
                .font_weight(FontWeight::SEMI_BOLD)
        };

        let content = match w.page {
            Page::Welcome => StackPanel::new().spacing(8.0).children((
                heading(t::WELCOME_TITLE),
                TextBlock::new().text(t::VERSION),
                TextBlock::new()
                    .text(t::WELCOME_BODY)
                    .text_wrapping(TextWrapping::Wrap),
            )),
            Page::Options => StackPanel::new().spacing(8.0).children((
                TextBlock::new().text(t::INSTALL_DIR),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        TextBox::new()
                            .text(w.target.clone())
                            .width(468.0)
                            .on_text_changed(context.callback(Message::Target)),
                        Button::new()
                            .width(96.0)
                            .on_click(context.message(Message::Browse))
                            .content(t::BROWSE),
                    )),
                TextBlock::new().text(t::SCOPE),
                RadioButton::new()
                    .group_name("scope")
                    .is_checked(w.scope == Scope::CurrentUser)
                    .on_checked(context.callback(|_| Message::Scope(Scope::CurrentUser)))
                    .content(t::SCOPE_CURRENT_USER),
                RadioButton::new()
                    .group_name("scope")
                    .is_checked(w.scope == Scope::AllUsers)
                    .on_checked(context.callback(|_| Message::Scope(Scope::AllUsers)))
                    .content(t::SCOPE_ALL_USERS),
                CheckBox::new()
                    .is_checked(w.desktop_shortcut)
                    .on_is_checked_changed(context.callback(Message::Desktop))
                    .content(t::DESKTOP_SHORTCUT),
                CheckBox::new()
                    .is_checked(w.autostart)
                    .on_is_checked_changed(context.callback(Message::Autostart))
                    .content(t::AUTOSTART),
                TextBlock::new()
                    .text(w.error.clone().unwrap_or_default())
                    .foreground(Color::rgb(0xC4, 0x2B, 0x1C)),
            )),
            Page::Progress => StackPanel::new().spacing(12.0).children((
                heading(w.progress_title()),
                ProgressBar::new()
                    .minimum(0.0)
                    .maximum(1.0)
                    .value(f64::from(w.fraction())),
                TextBlock::new()
                    .text(w.progress_detail())
                    .text_wrapping(TextWrapping::Wrap),
            )),
            Page::Finish => StackPanel::new().spacing(8.0).children((
                heading(t::FINISH_TITLE),
                TextBlock::new().text(t::FINISH_BODY),
                CheckBox::new()
                    .is_checked(w.launch_after)
                    .on_is_checked_changed(context.callback(Message::Launch))
                    .content(t::LAUNCH),
            )),
        };

        let primary_label = match w.page {
            Page::Options => t::INSTALL,
            Page::Finish => t::FINISH,
            _ => t::NEXT,
        };
        let cancel_label = if w.failed() { t::FINISH } else { t::CANCEL };
        let button = |label: &str, message: Message, visible: bool| {
            Button::new()
                .width(96.0)
                .opacity(if visible { 1.0 } else { 0.0 })
                .is_enabled(visible)
                .on_click(context.message(message))
                .content(label)
        };
        let buttons = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .horizontal_alignment(HorizontalAlignment::Right)
            .margin(Thickness::new(32.0, 0.0, 32.0, 24.0))
            .children((
                button(t::BACK, Message::Back, w.page == Page::Options),
                button(primary_label, Message::Primary, w.page != Page::Progress),
                button(
                    cancel_label,
                    Message::Cancel,
                    w.page != Page::Finish && !w.is_update(),
                ),
            ));

        StackPanel::new().children((
            banner,
            Border::new()
                .height(height - f64::from(BANNER_HEIGHT) - 56.0)
                .padding(Thickness::new(32.0, 16.0, 32.0, 0.0))
                .content(content),
            buttons,
        ))
    }
}

fn main() {
    App::run_component::<Installer>(()).unwrap();
}
