//! Renders every page with the software renderer, without an OS window.
//!
//! Set `NYANPASU_INSTALLER_PREVIEW_DIR` to also write the frames as PNG files.

use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

use slint::{
    ComponentHandle, ModelRc, PhysicalSize, PlatformError, SharedString, VecModel,
    language::ColorScheme,
    platform::{
        Platform, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

use crate::ui::{Existing, InstallerWindow, Page, Palette, Step, StepState, UpdateWindow};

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

const LANGUAGES: [&str; 6] = [
    "English",
    "日本語",
    "한국어",
    "Русский",
    "简体中文",
    "繁體中文",
];

/// Strings that come from the engine rather than from the UI translations.
struct Sample {
    locale: &'static str,
    install_dir: &'static str,
    space: &'static str,
    steps: [&'static str; 4],
    detail: &'static str,
    processes: &'static str,
    error: &'static str,
}

const EN: Sample = Sample {
    locale: "",
    install_dir: r"C:\Users\Nyanpasu\AppData\Local\Clash Nyanpasu",
    space: "Needs 186 MB. 412 GB free on C:.",
    steps: [
        "Stop running programs",
        "Copy program files",
        "Register with Windows",
        "Create shortcuts",
    ],
    detail: "Copying mihomo.exe (9 of 21)",
    processes: "Clash Nyanpasu.exe\nmihomo.exe",
    error: "Could not replace mihomo.exe: the file is in use by another process (os error 32).",
};

const ZH_CN: Sample = Sample {
    locale: "zh_CN",
    install_dir: r"C:\Users\Nyanpasu\AppData\Local\Clash Nyanpasu",
    space: "需要 186 MB，C: 盘可用 412 GB。",
    steps: [
        "停止正在运行的程序",
        "复制程序文件",
        "写入系统设置",
        "创建快捷方式",
    ],
    detail: "正在复制 mihomo.exe（9/21）",
    processes: "Clash Nyanpasu.exe\nmihomo.exe",
    error: "无法替换 mihomo.exe：另一个程序正在使用此文件。(os error 32)",
};

fn steps(sample: &Sample, active: usize) -> ModelRc<Step> {
    let rows: Vec<Step> = sample
        .steps
        .iter()
        .enumerate()
        .map(|(index, label)| Step {
            label: (*label).into(),
            state: match index.cmp(&active) {
                std::cmp::Ordering::Less => StepState::Done,
                std::cmp::Ordering::Equal => StepState::Active,
                std::cmp::Ordering::Greater => StepState::Pending,
            },
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn fill(window: &InstallerWindow, sample: &Sample) {
    let languages: Vec<SharedString> = LANGUAGES.iter().map(|&name| name.into()).collect();
    window.set_languages(ModelRc::new(VecModel::from(languages)));
    window.set_language(if sample.locale.is_empty() { 0 } else { 4 });
    window.set_version("2.0.0".into());
    window.set_arch("x64".into());
    window.set_installed_version("1.6.1".into());
    window.set_install_dir(sample.install_dir.into());
    window.set_space_text(sample.space.into());
    window.set_progress(0.42);
    window.set_progress_detail(sample.detail.into());
    window.set_steps(steps(sample, 1));
    window.set_log_text(
        "[12:01:03] Stopping core through nyanpasu-service\n[12:01:03] Waiting for Clash Nyanpasu.exe (pid 8124) to exit\n[12:01:04] Staging 21 files\n[12:01:04] Copying Clash Nyanpasu.exe\n[12:01:05] Copying clash-rs.exe\n[12:01:05] Copying mihomo.exe\n"
            .into(),
    );
    window.set_prompt_processes(sample.processes.into());
    window.set_error_text(sample.error.into());
    let license =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE"))
            .unwrap();
    window.set_license_text(license.into());
}

fn save(dir: Option<&Path>, name: &str, window: &slint::Window, clock: &Cell<Duration>) {
    // Let Fluent's transitions settle so the frame shows the final state.
    window.take_snapshot().unwrap();
    clock.set(clock.get() + Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let pixels = window.take_snapshot().unwrap();
    let Some(dir) = dir else { return };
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

/// One test: Slint's platform is per process and components stay on their thread.
#[test]
fn pages_render_in_both_schemes_and_languages() {
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        clock: clock.clone(),
    }))
    .unwrap();
    let preview = std::env::var_os("NYANPASU_INSTALLER_PREVIEW_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &preview {
        std::fs::create_dir_all(dir).unwrap();
    }
    let dir = preview.as_deref();

    for sample in [&EN, &ZH_CN] {
        for dark in [false, true] {
            let scheme = if dark {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            };
            let prefix = format!(
                "{}-{}",
                if sample.locale.is_empty() {
                    "en"
                } else {
                    sample.locale
                },
                if dark { "dark" } else { "light" }
            );

            let window = InstallerWindow::new().unwrap();
            slint::select_bundled_translation(sample.locale).unwrap();
            window.global::<Palette>().set_color_scheme(scheme);
            fill(&window, sample);
            window
                .window()
                .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
            window.window().set_size(PhysicalSize::new(640, 480));

            let pages = [
                ("1-welcome", Page::Welcome),
                ("2-options", Page::Options),
                ("3-maintenance", Page::Maintenance),
                ("4-license", Page::License),
                ("5-progress", Page::Progress),
                ("7-finished", Page::Finished),
                ("8-failed", Page::Failed),
                ("9-uninstall", Page::Uninstall),
            ];
            for (name, page) in pages {
                window.set_page(page);
                save(dir, &format!("{prefix}-{name}"), window.window(), &clock);
            }

            window.set_page(Page::Options);
            window.set_per_machine(true);
            save(
                dir,
                &format!("{prefix}-2-options-all-users"),
                window.window(),
                &clock,
            );

            window.set_page(Page::Maintenance);
            window.set_existing(Existing::Newer);
            window.set_installed_version("2.1.0".into());
            save(
                dir,
                &format!("{prefix}-3-maintenance-downgrade"),
                window.window(),
                &clock,
            );

            window.set_page(Page::Progress);
            window.set_prompt_visible(true);
            save(
                dir,
                &format!("{prefix}-6-progress-prompt"),
                window.window(),
                &clock,
            );
            window.set_prompt_visible(false);
            window.set_show_log(true);
            save(
                dir,
                &format!("{prefix}-6-progress-log"),
                window.window(),
                &clock,
            );

            let update = UpdateWindow::new().unwrap();
            update.global::<Palette>().set_color_scheme(scheme);
            update.set_from_version("1.6.1".into());
            update.set_to_version("2.0.0".into());
            update.set_progress(0.42);
            update.set_progress_detail(sample.detail.into());
            update
                .window()
                .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
            update.window().set_size(PhysicalSize::new(440, 150));
            save(dir, &format!("{prefix}-0-update"), update.window(), &clock);
        }
    }
    slint::select_bundled_translation("").unwrap();
}
