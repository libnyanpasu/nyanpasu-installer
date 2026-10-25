//! Render real Snapshot values without creating an OS window. Preview PNGs are
//! opt-in; all six locales and both schemes always exercise the 640×480 layout.
use crate::{
    language::Language,
    render::{View, render},
    ui::{InstallerWindow, Palette, UpdateWindow},
};
use nyanpasu_installer_core::{
    Action, Choices, Dependency, DependencyKind, DependencyState, Detail, Event, Failure,
    FailureKind, LogLine, Maintenance, PendingPrompt, Phase, PrimaryAction, Prompt, Scope, Screen,
    Snapshot, Step, StepKind, StepState, VersionRelation, model::Product,
};
use slint::{
    ComponentHandle, PhysicalSize, PlatformError,
    language::ColorScheme,
    platform::{
        Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicI32, AtomicU64},
    time::Duration,
};
use strum::IntoEnumIterator;

struct HeadlessPlatform {
    clock: Rc<Cell<Duration>>,
}
impl Platform for HeadlessPlatform {
    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }
}
fn sample() -> Snapshot {
    Snapshot {
        reboot_required: false,
        product: Product {
            name: "Clash Nyanpasu".into(),
            manufacturer: "Nyanpasu".into(),
            identifier: "invalid.preview.only".into(),
            version: "2.0.0".parse().unwrap(),
            main_binary: "preview.exe".into(),
        },
        license_text: Some(
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE"))
                .unwrap(),
        ),
        revision: 1,
        screen: Screen::Welcome,
        primary_action: Some(PrimaryAction::Install),
        choices: Choices {
            scope: Scope::CurrentUser,
            directory: r"C:\Users\Nyanpasu\AppData\Local\Clash Nyanpasu".into(),
            maintenance: Maintenance::Overwrite,
            desktop_shortcut: true,
            remove_data: false,
            launch_after: true,
            language: "en".into(),
        },
        actions: vec![
            Action::Next,
            Action::Customize,
            Action::QuickInstall,
            Action::ShowLicense,
            Action::SetLanguage,
        ],
        scopes: vec![Scope::CurrentUser, Scope::AllUsers],
        maintenance_choices: vec![Maintenance::Overwrite, Maintenance::UninstallFirst],
        location_locked: false,
        directory_unwritable: false,
        has_license: true,
        existing_version: None,
        relation: None,
        steps: vec![],
        dependencies: vec![],
        progress: 0.,
        detail: Detail::None,
        pending_prompt: None,
        failure: None,
        log_lines: vec![],
        log_path: r"C:\Temp\preview-installer.log".into(),
        ready: true,
        busy: false,
        elevating: false,
        can_cancel: false,
        can_finish: false,
        can_close: true,
        exit_code: None,
        should_close: false,
    }
}
fn cases() -> Vec<(String, Snapshot)> {
    let mut cases = vec![];
    for screen in Screen::iter() {
        let mut s = sample();
        s.screen = screen;
        s.actions = match screen {
            Screen::Welcome => s.actions,
            Screen::Options => vec![
                Action::Next,
                Action::Back,
                Action::SelectScope,
                Action::SetInstallDir,
                Action::ShowLicense,
                Action::SetDesktopShortcut,
            ],
            Screen::Maintenance => vec![Action::Next, Action::Back, Action::ChooseMaintenance],
            Screen::License => vec![Action::Back],
            Screen::Uninstall => vec![Action::Next, Action::SetRemoveData],
            Screen::Finished => vec![Action::SetLaunchAfter],
            _ => vec![],
        };
        if screen == Screen::Maintenance {
            s.existing_version = Some("1.6.1".parse().unwrap());
            s.relation = Some(VersionRelation::Upgrade);
            s.primary_action = Some(PrimaryAction::Upgrade);
        }
        if matches!(screen, Screen::Progress | Screen::PassiveProgress) {
            s.busy = true;
            s.can_close = false;
            s.can_cancel = true;
            s.progress = 0.42;
            s.steps = vec![
                Step {
                    kind: StepKind::StopApps,
                    state: StepState::Complete,
                },
                Step {
                    kind: StepKind::CopyFiles,
                    state: StepState::Running,
                },
                Step {
                    kind: StepKind::Register,
                    state: StepState::Pending,
                },
                Step {
                    kind: StepKind::Shortcuts,
                    state: StepState::Pending,
                },
            ];
            s.detail = Detail::Copying {
                file: "example-core.exe".into(),
                done: 12641894,
                len: 28089344,
                index: 9,
                total: 21,
            };
            s.existing_version = Some("1.6.1".parse().unwrap());
            s.log_lines = vec![
                LogLine::Event(Event::Phase(Phase::BeforeInstall)),
                LogLine::Event(Event::StepStarted {
                    step: StepKind::StopApps,
                }),
                LogLine::Event(Event::StepStarted {
                    step: StepKind::CopyFiles,
                }),
            ];
            s.log_lines.extend([
                LogLine::Event(Event::Warning {
                    phase: Phase::StopApp,
                    plugin: "TestPlugin",
                    technical: "sample diagnostic".into(),
                }),
                LogLine::Event(Event::UnknownOption("/TEST".into())),
                LogLine::Event(Event::Progress {
                    step: StepKind::CopyFiles,
                    done: 9,
                    total: 21,
                    detail: s.detail.clone(),
                }),
            ]);
        }
        if screen == Screen::Finished {
            s.can_finish = true;
            s.exit_code = Some(0);
            s.primary_action = Some(PrimaryAction::Finish);
        }
        if screen == Screen::Failed {
            s.failure = Some(Failure {
                kind: FailureKind::Installation,
                technical: "Could not replace example-core.exe: the file is in use (os error 32)."
                    .into(),
            });
        }
        if screen == Screen::Uninstall {
            s.choices.maintenance = Maintenance::Uninstall;
            s.primary_action = Some(PrimaryAction::Uninstall);
            s.existing_version = Some("2.0.0".parse().unwrap());
        }
        cases.push((format!("{screen:?}").to_lowercase(), s));
    }
    let option = cases
        .iter()
        .find(|(_, s)| s.screen == Screen::Options)
        .unwrap()
        .1
        .clone();
    let mut all = option.clone();
    all.choices.scope = Scope::AllUsers;
    all.choices.directory = r"C:\Program Files\Clash Nyanpasu".into();
    cases.push(("options-all-users".into(), all));
    let mut locked = option.clone();
    locked.location_locked = true;
    locked.scopes = vec![Scope::CurrentUser];
    locked
        .actions
        .retain(|a| !matches!(a, Action::SelectScope | Action::SetInstallDir));
    cases.push(("options-locked".into(), locked));
    let mut unwritable = option;
    unwritable.directory_unwritable = true;
    cases.push(("options-unwritable".into(), unwritable));
    let maintenance = cases
        .iter()
        .find(|(_, s)| s.screen == Screen::Maintenance)
        .unwrap()
        .1
        .clone();
    let mut same = maintenance.clone();
    same.relation = Some(VersionRelation::Same);
    same.existing_version = Some("2.0.0".parse().unwrap());
    same.maintenance_choices.push(Maintenance::Uninstall);
    same.choices.maintenance = Maintenance::Uninstall;
    same.primary_action = Some(PrimaryAction::Uninstall);
    cases.push(("maintenance-same-uninstall".into(), same));
    let mut newer = maintenance;
    newer.relation = Some(VersionRelation::Downgrade);
    newer.existing_version = Some("2.1.0".parse().unwrap());
    newer.primary_action = Some(PrimaryAction::Downgrade);
    cases.push(("maintenance-newer".into(), newer.clone()));
    newer.actions.retain(|a| *a != Action::Next);
    cases.push(("maintenance-downgrade-denied".into(), newer));
    let progress = cases
        .iter()
        .find(|(_, s)| s.screen == Screen::Progress)
        .unwrap()
        .1
        .clone();
    let mut prompt = progress.clone();
    prompt.pending_prompt = Some(PendingPrompt {
        id: 4,
        prompt: Prompt::ProcessesRunning {
            names: vec!["Example Test.exe".into(), "example-core.exe".into()],
        },
    });
    cases.push(("progress-prompt".into(), prompt.clone()));
    prompt.pending_prompt = Some(PendingPrompt {
        id: 5,
        prompt: Prompt::PrivilegedCleanupDeclined {
            items: vec![
                "example-service".into(),
                "HKLM/StartupApproved: Example Test".into(),
            ],
        },
    });
    cases.push(("progress-elevation-declined".into(), prompt));
    cases.push(("progress-log".into(), progress.clone()));
    let mut vc = progress.clone();
    vc.detail = Detail::Dependency {
        kind: DependencyKind::VcRuntime,
        state: DependencyState::Installing,
    };
    vc.steps.insert(
        0,
        Step {
            kind: StepKind::Dependencies,
            state: StepState::Running,
        },
    );
    vc.dependencies = vec![Dependency {
        kind: DependencyKind::VcRuntime,
        state: DependencyState::Installing,
        required: Some("14.51".into()),
    }];
    cases.push(("progress-vc-runtime".into(), vc.clone()));
    vc.pending_prompt = Some(PendingPrompt {
        id: 99,
        prompt: Prompt::VcRuntimeFailed,
    });
    cases.push(("progress-vc-runtime-failed".into(), vc));
    let mut waiting = progress.clone();
    waiting.detail = Detail::WaitingForApp {
        name: "Example Test.exe".into(),
    };
    cases.push(("progress-waiting".into(), waiting));
    let mut extra = progress;
    extra.steps = vec![
        Step {
            kind: StepKind::Dependencies,
            state: StepState::Complete,
        },
        Step {
            kind: StepKind::RemoveFiles,
            state: StepState::Failed,
        },
        Step {
            kind: StepKind::Rollback,
            state: StepState::Running,
        },
    ];
    cases.push(("progress-rollback".into(), extra));
    let mut done = cases
        .iter()
        .find(|(_, s)| s.screen == Screen::Finished)
        .unwrap()
        .1
        .clone();
    done.reboot_required = true;
    cases.push(("finished-reboot-required".into(), done.clone()));
    done.reboot_required = false;
    done.choices.maintenance = Maintenance::Uninstall;
    done.actions.clear();
    cases.push(("finished-uninstall".into(), done));
    for kind in [
        FailureKind::DowngradeDenied,
        FailureKind::DirectoryUnwritable,
        FailureKind::Cancelled,
        FailureKind::Installation,
        FailureKind::Uninstallation,
    ] {
        let mut s = sample();
        s.screen = Screen::Failed;
        s.actions.clear();
        s.failure = Some(Failure {
            kind,
            technical: "Example technical detail\n".repeat(20),
        });
        s.log_lines.push(LogLine::Failure {
            kind,
            technical: "sample".into(),
        });
        cases.push((format!("failed-{kind:?}").to_lowercase(), s));
    }
    for screen in [Screen::Finished, Screen::Failed] {
        let mut s = cases
            .iter()
            .find(|(_, s)| s.screen == screen)
            .unwrap()
            .1
            .clone();
        s.log_lines = vec![
            LogLine::Event(Event::Phase(Phase::AfterFiles)),
            LogLine::Completed {
                exit_code: s.exit_code.unwrap_or(1),
            },
        ];
        cases.push((format!("{screen:?}-log").to_lowercase(), s));
    }
    let mut passive = cases
        .iter()
        .find(|(_, s)| s.screen == Screen::PassiveProgress)
        .unwrap()
        .1
        .clone();
    passive.existing_version = None;
    cases.push(("passive-install".into(), passive.clone()));
    passive.choices.maintenance = Maintenance::Uninstall;
    cases.push(("passive-uninstall".into(), passive));
    let progress = cases
        .iter()
        .find(|(name, _)| name == "progress")
        .unwrap()
        .1
        .clone();
    for (name, vc_state, web_state) in [
        (
            "dependencies-checking",
            DependencyState::Pending,
            DependencyState::Checking,
        ),
        (
            "dependencies-downloading",
            DependencyState::Satisfied {
                version: Some("14.51.36231".into()),
            },
            DependencyState::Downloading {
                done: 4194304,
                total: Some(10485760),
            },
        ),
        (
            "dependencies-installing",
            DependencyState::Installing,
            DependencyState::Satisfied {
                version: Some("142.0.3595.90".into()),
            },
        ),
        (
            "dependencies-copying-log",
            DependencyState::Satisfied {
                version: Some("14.51.36231".into()),
            },
            DependencyState::Installed {
                version: Some("142.0.3595.90".into()),
            },
        ),
        (
            "dependencies-failed",
            DependencyState::Failed,
            DependencyState::Satisfied {
                version: Some("142.0.3595.90".into()),
            },
        ),
    ] {
        let mut s = progress.clone();
        s.dependencies = vec![
            Dependency {
                kind: DependencyKind::VcRuntime,
                state: vc_state.clone(),
                required: Some("14.51".into()),
            },
            Dependency {
                kind: DependencyKind::WebView2,
                state: web_state.clone(),
                required: None,
            },
        ];
        let copying = name.ends_with("-log");
        s.steps.insert(
            0,
            Step {
                kind: StepKind::Dependencies,
                state: if copying {
                    StepState::Complete
                } else if vc_state == DependencyState::Failed {
                    StepState::Failed
                } else {
                    StepState::Running
                },
            },
        );
        if !copying {
            for step in s.steps.iter_mut().skip(1) {
                step.state = StepState::Pending;
            }
            let (kind, state) = if matches!(
                web_state,
                DependencyState::Checking | DependencyState::Downloading { .. }
            ) {
                (DependencyKind::WebView2, web_state.clone())
            } else {
                (DependencyKind::VcRuntime, vc_state.clone())
            };
            s.detail = Detail::Dependency { kind, state };
        }
        s.log_lines = s
            .dependencies
            .iter()
            .map(|d| {
                LogLine::Event(Event::Dependency {
                    kind: d.kind,
                    state: d.state.clone(),
                })
            })
            .collect();
        if copying {
            s.log_lines = vec![
                LogLine::Event(Event::StepStarted {
                    step: StepKind::Dependencies,
                }),
                LogLine::Event(Event::Dependency {
                    kind: DependencyKind::VcRuntime,
                    state: vc_state,
                }),
                LogLine::Event(Event::Dependency {
                    kind: DependencyKind::WebView2,
                    state: DependencyState::Checking,
                }),
                LogLine::Event(Event::Downloaded {
                    kind: DependencyKind::WebView2,
                    len: 10485760,
                }),
                LogLine::Event(Event::Dependency {
                    kind: DependencyKind::WebView2,
                    state: DependencyState::Installing,
                }),
                LogLine::Event(Event::Dependency {
                    kind: DependencyKind::WebView2,
                    state: web_state,
                }),
                LogLine::Event(Event::StepStarted {
                    step: StepKind::CopyFiles,
                }),
                LogLine::Event(Event::FileExtracted {
                    file: "clash.exe".into(),
                    len: 28089344,
                }),
                LogLine::Event(Event::FileExtracted {
                    file: "config.yaml".into(),
                    len: 1023,
                }),
                LogLine::Event(Event::FileExtracted {
                    file: "helper.exe".into(),
                    len: 1264189,
                }),
                LogLine::Event(Event::Progress {
                    step: StepKind::CopyFiles,
                    done: 12641894,
                    total: 28089344,
                    detail: s.detail.clone(),
                }),
            ];
        }

        cases.push((name.into(), s));
    }
    // The quick install's location dialog over the welcome page.
    let welcome = cases
        .iter()
        .find(|(name, _)| name == "welcome")
        .unwrap()
        .1
        .clone();
    cases.push(("welcome-confirm".into(), welcome));
    cases
}
fn save(
    dir: Option<&Path>,
    name: &str,
    window: &slint::Window,
    clock: &Cell<Duration>,
    expected: (u32, u32),
) {
    window.take_snapshot().unwrap();
    clock.set(clock.get() + Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let pixels = window.take_snapshot().unwrap();
    assert_eq!(
        (pixels.width(), pixels.height()),
        expected,
        "layout expanded: {name}"
    );
    if let Some(dir) = dir {
        let file = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, pixels.width(), pixels.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(pixels.as_bytes())
            .unwrap();
    }
}
#[test]
fn snapshots_render_in_every_locale_and_scheme() {
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        clock: clock.clone(),
    }))
    .unwrap();
    let preview = std::env::var_os("NYANPASU_INSTALLER_PREVIEW_DIR").map(PathBuf::from);
    if let Some(dir) = &preview {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cases = cases();
    // Keep existing animation ticks stable when adding preview cases.
    for dependencies in [false, true] {
        for language in Language::iter() {
            for dark in [false, true] {
                let scheme = if dark {
                    ColorScheme::Dark
                } else {
                    ColorScheme::Light
                };
                for (name, source) in cases
                    .iter()
                    .filter(|(name, _)| name.starts_with("dependencies-") == dependencies)
                {
                    let mut s = source.clone();
                    s.choices.language = language.locale().into();
                    let view = if s.screen == Screen::PassiveProgress {
                        let w = UpdateWindow::new().unwrap();
                        w.global::<Palette>().set_color_scheme(scheme);
                        View::Update(w)
                    } else {
                        let w = InstallerWindow::new().unwrap();
                        w.global::<Palette>().set_color_scheme(scheme);
                        w.global::<crate::ui::ViewState>()
                            .set_show_log(name.ends_with("-log"));
                        w.global::<crate::ui::ViewState>()
                            .set_confirming_location(name.ends_with("-confirm"));
                        w.global::<crate::ui::ViewState>()
                            .set_monospace_font(crate::font::monospace_font().into());
                        // No DWM composes the logo here.
                        w.global::<crate::ui::ViewState>().set_logo_still(true);
                        View::Installer(w)
                    };
                    slint::select_bundled_translation(language.locale()).unwrap();
                    render(&view, &s);
                    let size = if s.screen == Screen::PassiveProgress {
                        (440, 150)
                    } else {
                        (640, 480)
                    };
                    view.window()
                        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
                    view.window().set_size(PhysicalSize::new(size.0, size.1));
                    save(
                        preview.as_deref(),
                        &format!(
                            "{}-{}-{name}",
                            language.locale(),
                            if dark { "dark" } else { "light" }
                        ),
                        view.window(),
                        &clock,
                        size,
                    );
                    if let View::Installer(w) = &view {
                        if s.location_locked {
                            assert!(!w.global::<crate::ui::ViewState>().get_can_scope());
                            assert!(!w.global::<crate::ui::ViewState>().get_can_directory());
                        }
                        if s.directory_unwritable {
                            assert!(w.global::<crate::ui::ViewState>().get_scope_machine());
                            assert!(w.global::<crate::ui::ViewState>().get_can_scope());
                        }
                    }
                }
            }
        }
    }
    // With Mica, the base (header, footer) lets the backdrop through and the
    // content layer tints it.
    // Rendered last so the cases above keep their animation ticks.
    for dark in [false, true] {
        for (name, source) in cases.iter().filter(|(name, _)| {
            ["welcome", "progress-log", "passiveprogress"].contains(&name.as_str())
        }) {
            let s = source.clone();
            let scheme = if dark {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            };
            let (view, size) = if s.screen == Screen::PassiveProgress {
                let w = UpdateWindow::new().unwrap();
                w.global::<Palette>().set_color_scheme(scheme);
                w.global::<crate::ui::ViewState>().set_backdrop(true);
                (View::Update(w), (440, 150))
            } else {
                let w = InstallerWindow::new().unwrap();
                w.global::<Palette>().set_color_scheme(scheme);
                let state = w.global::<crate::ui::ViewState>();
                state.set_show_log(name.ends_with("-log"));
                state.set_monospace_font(crate::font::monospace_font().into());
                state.set_backdrop(true);
                (View::Installer(w), (640, 480))
            };
            slint::select_bundled_translation(Language::English.locale()).unwrap();
            render(&view, &s);
            view.window()
                .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
            view.window().set_size(PhysicalSize::new(size.0, size.1));
            save(
                preview.as_deref(),
                &format!("backdrop-{}-{name}", if dark { "dark" } else { "light" }),
                view.window(),
                &clock,
                size,
            );
            let pixels = view.window().take_snapshot().unwrap();
            let alpha = |x: u32, y: u32| pixels.as_slice()[(y * pixels.width() + x) as usize].a;
            let (right, bottom) = (size.0 - 2, size.1 - 2);
            assert_eq!(alpha(right, bottom), 0, "base lets Mica through: {name}");
            if s.screen != Screen::PassiveProgress {
                let layer = alpha(right, size.1 / 2);
                assert!(
                    0 < layer && layer < 255,
                    "content layer is translucent: {name}"
                );
            }
        }
    }
    // An older update cannot undo a newer screen, even beyond f32's integer precision.
    let w = InstallerWindow::new().unwrap();
    let mut s = sample();
    s.revision = (1u64 << 54) + 1;
    render(&View::Installer(w.clone_strong()), &s);
    let revision = AtomicU64::new(s.revision);
    s.revision -= 1;
    s.screen = Screen::Failed;
    crate::apply_update(
        View::Installer(w.clone_strong()),
        s,
        &revision,
        &AtomicI32::new(0),
    );
    assert_eq!(
        w.global::<crate::ui::ViewState>().get_page(),
        crate::ui::Page::Welcome
    );
}

#[test]
fn every_translation_has_all_messages_and_format_arguments() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    fn sources(dir: &Path) -> String {
        let mut source = String::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                source.push_str(&sources(&path));
            } else if path.extension().is_some_and(|ext| ext == "slint") {
                source.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
        source
    }
    let source = sources(&root.join("ui"));
    let keys: std::collections::BTreeSet<_> = source
        .split("@tr(\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect();
    for language in Language::iter() {
        let po = std::fs::read_to_string(root.join(format!(
            "translations/{}/LC_MESSAGES/nyanpasu-installer-slint.po",
            language.locale()
        )))
        .unwrap();
        let po = po.replace("\r\n", "\n");
        for key in &keys {
            let prefix = format!("msgid \"{key}\"\nmsgstr \"");
            let value = po
                .split_once(&prefix)
                .unwrap_or_else(|| panic!("{} missing {key}", language.locale()))
                .1
                .split('"')
                .next()
                .unwrap();
            assert!(!value.is_empty());
            assert_eq!(
                key.matches("{}").count(),
                value.matches("{}").count(),
                "{}: {key}",
                language.locale()
            );
        }
    }
}
