//! Snapshot-to-widget mapping; policy stays in core.
use nyanpasu_installer_core::{
    Action, Dependency, DependencyKind, DependencyState, Detail, Event, FailureKind, LogLine,
    Maintenance, Phase, PrimaryAction, Prompt, Scope, Screen, Snapshot, StepKind, StepState,
    VersionRelation,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use strum::{EnumProperty, IntoEnumIterator};

use crate::{font, language::Language, ui};

pub(crate) enum View {
    Installer(ui::InstallerWindow),
    Update(ui::UpdateWindow),
}
impl View {
    pub fn window(&self) -> &slint::Window {
        match self {
            Self::Installer(w) => w.window(),
            Self::Update(w) => w.window(),
        }
    }
    fn texts(&self) -> ui::Texts<'_> {
        match self {
            Self::Installer(w) => w.global::<ui::Texts>(),
            Self::Update(w) => w.global::<ui::Texts>(),
        }
    }
}

/// The only mapping from the domain snapshot to either window's properties.
pub(crate) fn render(view: &View, s: &Snapshot) {
    let language = Language::from_id(&s.choices.language);
    let family = font::select_language(language);
    let text = view.texts();
    let detail = detail_text(&text, &s.detail, language);
    match view {
        View::Update(window) => {
            let w = window.global::<ui::ViewState>();
            w.set_ui_font(family.into());
            w.set_uninstalling(s.choices.maintenance == Maintenance::Uninstall);
            w.set_product(s.product.name.as_str().into());
            w.set_from_version(
                s.existing_version
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default()
                    .into(),
            );
            w.set_to_version(s.product.version.to_string().into());
            w.set_progress(s.progress as f32);
            w.set_progress_detail(detail);
        }
        View::Installer(window) => {
            let w = window.global::<ui::ViewState>();
            let action = |a| s.actions.contains(&a);
            w.set_page(match s.screen {
                Screen::Welcome => ui::Page::Welcome,
                Screen::Options => ui::Page::Options,
                Screen::Maintenance => ui::Page::Maintenance,
                Screen::License => ui::Page::License,
                Screen::Progress | Screen::PassiveProgress => ui::Page::Progress,
                Screen::Finished => ui::Page::Finished,
                Screen::Failed => ui::Page::Failed,
                Screen::Uninstall => ui::Page::Uninstall,
            });
            w.set_product(s.product.name.as_str().into());
            w.set_version(s.product.version.to_string().into());
            w.set_ui_font(family.into());
            if w.get_languages().row_count() == 0 {
                let rows = Language::iter()
                    .map(|language| ui::LanguageChoice {
                        label: language.get_str("name").unwrap().into(),
                        family: font::family(language).into(),
                    })
                    .collect::<Vec<_>>();
                w.set_languages(ModelRc::new(VecModel::from(rows)));
            }
            w.set_language(language as i32);
            w.set_primary_text(primary_text(&text, s.primary_action));
            w.set_can_primary(action(Action::Next) || action(Action::QuickInstall));
            w.set_can_back(action(Action::Back));
            w.set_can_customize(action(Action::Customize));
            w.set_can_language(action(Action::SetLanguage));
            w.set_can_scope(action(Action::SelectScope));
            w.set_scope_user(s.scopes.contains(&Scope::CurrentUser));
            w.set_scope_machine(s.scopes.contains(&Scope::AllUsers));
            w.set_can_directory(action(Action::SetInstallDir));
            w.set_location_locked(s.location_locked);
            w.set_directory_unwritable(s.directory_unwritable);
            w.set_can_option(action(Action::SetOption));
            w.set_can_launch(action(Action::SetLaunchAfter));
            w.set_can_remove(action(Action::SetRemoveData));
            w.set_can_cancel(s.can_cancel);
            w.set_can_close(s.can_close);
            w.set_can_finish(s.can_finish);
            w.set_has_license(s.has_license);
            w.set_can_license(action(Action::ShowLicense));
            w.set_can_maintenance(action(Action::ChooseMaintenance));
            w.set_offer_overwrite(s.maintenance_choices.contains(&Maintenance::Overwrite));
            w.set_offer_uninstall_first(
                s.maintenance_choices.contains(&Maintenance::UninstallFirst),
            );
            w.set_offer_uninstall(s.maintenance_choices.contains(&Maintenance::Uninstall));
            w.set_downgrade_denied(
                s.ready
                    && !s.busy
                    && s.relation == Some(VersionRelation::Downgrade)
                    && !action(Action::Next),
            );
            w.set_per_machine(s.choices.scope == Scope::AllUsers);
            let directory = s.choices.directory.to_string_lossy();
            w.set_install_dir(directory.as_ref().into());
            // A zero-width space after each separator lets a long path wrap
            // between folders instead of inside a name.
            w.set_install_dir_shown(directory.replace('\\', "\\\u{200b}").into());
            w.set_license_name(s.license_name.as_str().into());
            use nyanpasu_installer_core::options;
            w.set_show_storage_hint(s.show_storage_hint);
            let mut specs = s.choices.options.iter().collect::<Vec<_>>();
            specs.sort_by_key(|(_, state)| state.order);
            let rows = specs
                .into_iter()
                .map(|(id, state)| {
                    let label = match id.as_str() {
                        options::PATH => text.get_opt_path(),
                        options::DESKTOP => text.get_opt_desktop(),
                        options::START => text.get_opt_start(),
                        options::AUTO => text.get_opt_auto(),
                        _ => id.as_str().into(),
                    };
                    ui::HookChoice {
                        id: id.as_str().into(),
                        locked: state.disabled,
                        label,
                        active: state.checked,
                    }
                })
                .collect::<Vec<_>>();
            w.set_options(ModelRc::new(VecModel::from(rows)));
            w.set_launch_after(s.choices.launch_after);
            w.set_delete_data(s.choices.remove_data);
            w.set_maintenance(match s.choices.maintenance {
                Maintenance::Overwrite => 0,
                Maintenance::UninstallFirst => 1,
                Maintenance::Uninstall => 2,
            });
            w.set_uninstalling(s.choices.maintenance == Maintenance::Uninstall);
            w.set_installed_version(
                s.existing_version
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default()
                    .into(),
            );
            w.set_existing(match s.relation {
                Some(VersionRelation::Upgrade) | None => ui::Existing::Older,
                Some(VersionRelation::Same) => ui::Existing::Same,
                Some(VersionRelation::Downgrade) => ui::Existing::Newer,
            });
            w.set_progress(s.progress as f32);
            w.set_progress_detail(detail);
            let mut steps = Vec::new();
            for step in &s.steps {
                steps.push(ui::Step {
                    label: step_text(&text, step.kind),
                    state: step_state(step.state),
                    child: false,
                });
                if step.kind == StepKind::Dependencies {
                    for child in &s.dependencies {
                        let state = match &child.state {
                            DependencyState::Pending => StepState::Pending,
                            DependencyState::Failed => StepState::Failed,
                            s if s.terminal() => StepState::Complete,
                            _ => StepState::Running,
                        };
                        steps.push(ui::Step {
                            label: dependency_summary(&text, child, language),
                            state: step_state(state),
                            child: true,
                        });
                    }
                }
            }
            w.set_steps(ModelRc::new(VecModel::from(steps)));
            w.set_prompt_privileged(
                s.pending_prompt
                    .as_ref()
                    .is_some_and(|p| matches!(p.prompt, Prompt::PrivilegedCleanupDeclined { .. })),
            );
            w.set_reboot_required(s.reboot_required);
            w.set_prompt_vc_runtime(
                s.pending_prompt
                    .as_ref()
                    .is_some_and(|p| p.prompt == Prompt::VcRuntimeFailed),
            );
            w.set_prompt_visible(s.pending_prompt.is_some());
            w.set_prompt_id(
                s.pending_prompt
                    .as_ref()
                    .map(|p| p.id.to_string())
                    .unwrap_or_default()
                    .into(),
            );
            w.set_prompt_processes(
                s.pending_prompt
                    .as_ref()
                    .map(|p| match &p.prompt {
                        Prompt::VcRuntimeFailed => String::new(),
                        Prompt::PrivilegedCleanupDeclined { items } => items.join("\n"),
                        Prompt::ProcessesRunning { names } => names
                            .iter()
                            .map(|name| text.invoke_process(name.as_str().into()).to_string())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    })
                    .unwrap_or_default()
                    .into(),
            );
            w.set_failure_title(
                s.failure
                    .as_ref()
                    .map(|f| failure_text(&text, f.kind))
                    .unwrap_or_default(),
            );
            w.set_error_text(
                s.failure
                    .as_ref()
                    .map(|f| f.technical.as_str())
                    .unwrap_or_default()
                    .into(),
            );
            w.set_license_text(s.license_text.as_deref().unwrap_or_default().into());
            w.set_log_path(s.log_path.to_string_lossy().as_ref().into());
            w.set_log_text(
                s.log_lines
                    .iter()
                    .map(|line| log_text(&text, line, language, &s.dependencies))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            );
        }
    }
}

fn step_text(t: &ui::Texts<'_>, kind: StepKind) -> SharedString {
    match kind {
        StepKind::StopApps => t.get_stop_apps(),
        StepKind::CopyFiles => t.get_copy_files(),
        StepKind::Register => t.get_register(),
        StepKind::Shortcuts => t.get_shortcuts(),
        StepKind::RemoveFiles => t.get_remove_files(),
        StepKind::Rollback => t.get_rollback(),
        StepKind::Dependencies => t.get_dependencies(),
    }
}
fn step_state(state: StepState) -> ui::StepState {
    match state {
        StepState::Pending => ui::StepState::Pending,
        StepState::Running => ui::StepState::Active,
        StepState::Complete => ui::StepState::Done,
        StepState::Failed => ui::StepState::Failed,
    }
}
fn dependency_name(t: &ui::Texts<'_>, kind: DependencyKind) -> SharedString {
    match kind {
        DependencyKind::VcRuntime => t.get_vc_name(),
        DependencyKind::WebView2 => t.get_webview_name(),
    }
}
fn transfer_text(
    t: &ui::Texts<'_>,
    name: &str,
    done: u64,
    total: Option<u64>,
    download: bool,
    language: Language,
) -> SharedString {
    let (amount, known) = crate::transfer::amounts(done, total, language);
    if let Some((percent, len)) = known {
        let percent = i32::from(percent);
        if download {
            t.invoke_downloading(name.into(), percent, amount.into(), len.into())
        } else {
            t.invoke_extracting(name.into(), percent, amount.into(), len.into())
        }
    } else {
        t.invoke_downloading_unknown(name.into(), amount.into())
    }
}
fn dependency_text(
    t: &ui::Texts<'_>,
    kind: DependencyKind,
    state: &DependencyState,
    required: Option<&str>,
    language: Language,
) -> SharedString {
    let name = dependency_name(t, kind);
    let status = match state {
        DependencyState::Pending => t.get_pending(),
        DependencyState::Checking => t.get_checking(),
        DependencyState::Satisfied { version } => {
            let found = t.invoke_found(version.as_deref().unwrap_or_default().into());
            if let Some(required) = required {
                t.invoke_required(found, required.into())
            } else {
                found
            }
        }
        DependencyState::Downloading { done, total } => {
            return transfer_text(t, &name, *done, *total, true, language);
        }
        DependencyState::Verifying => t.get_verifying(),
        DependencyState::Installing => t.get_installing(),
        DependencyState::Installed { version } => {
            t.invoke_installed(version.as_deref().unwrap_or_default().into())
        }
        DependencyState::Failed => t.get_dependency_failed(),
        DependencyState::Continued => t.get_continued(),
    };
    format!("{name}: {status}").into()
}
fn dependency_summary(t: &ui::Texts<'_>, child: &Dependency, language: Language) -> SharedString {
    if let DependencyState::Downloading { done, total } = child.state {
        let downloading = t.invoke_download_start(dependency_name(t, child.kind));
        if let Some(total) = total {
            format!(
                "{downloading}  {}%",
                crate::transfer::percentage(done, total)
            )
            .into()
        } else {
            downloading
        }
    } else {
        dependency_text(
            t,
            child.kind,
            &child.state,
            child.required.as_deref(),
            language,
        )
    }
}
fn detail_text(t: &ui::Texts<'_>, detail: &Detail, language: Language) -> SharedString {
    match detail {
        Detail::Dependency { kind, state } => dependency_text(t, *kind, state, None, language),
        Detail::None => SharedString::default(),
        Detail::Copying {
            file, done, len, ..
        } => transfer_text(t, file, *done, Some(*len), false, language),
        Detail::WaitingForApp { name } => t.invoke_waiting(name.as_str().into()),
    }
}
fn failure_text(t: &ui::Texts<'_>, kind: FailureKind) -> SharedString {
    match kind {
        FailureKind::DowngradeDenied => t.get_downgrade_denied(),
        FailureKind::DirectoryUnwritable => t.get_directory_unwritable(),
        FailureKind::Cancelled => t.get_cancelled(),
        FailureKind::Installation => t.get_installation_failed(),
        FailureKind::Uninstallation => t.get_uninstallation_failed(),
    }
}
fn primary_text(t: &ui::Texts<'_>, action: Option<PrimaryAction>) -> SharedString {
    match action {
        Some(PrimaryAction::Install) | None => t.get_install(),
        Some(PrimaryAction::Upgrade) => t.get_upgrade(),
        Some(PrimaryAction::Downgrade) => t.get_downgrade(),
        Some(PrimaryAction::Reinstall) => t.get_reinstall(),
        Some(PrimaryAction::Uninstall) => t.get_uninstall(),
        Some(PrimaryAction::Back) => t.get_back(),
        Some(PrimaryAction::Finish) => t.get_finish(),
        Some(PrimaryAction::Close) => t.get_close(),
    }
}
fn phase_text(t: &ui::Texts<'_>, phase: Phase) -> SharedString {
    match phase {
        Phase::Init => t.get_init(),
        Phase::BeforeInstall => t.get_before_install(),
        Phase::StopApp => t.get_stop_apps(),
        Phase::AfterFiles => t.get_after_files(),
        Phase::AfterInstall => t.get_after_install(),
        Phase::BeforeUninstall => t.get_before_uninstall(),
        Phase::AfterUninstall => t.get_after_uninstall(),
        Phase::Launch => t.get_launch(),
    }
}
fn log_text(
    t: &ui::Texts<'_>,
    line: &LogLine,
    language: Language,
    dependencies: &[Dependency],
) -> String {
    match line {
        LogLine::Event(Event::StepStarted { step }) => step_text(t, *step).to_string(),
        LogLine::Event(Event::RebootRequired) => t.get_restart_recommended().to_string(),
        LogLine::Event(Event::Phase(phase)) => phase_text(t, *phase).to_string(),
        LogLine::Event(Event::FileStarted { file, .. }) => {
            t.invoke_extract_start(file.as_str().into()).to_string()
        }
        LogLine::Event(Event::FileExtracted { file, len }) => t
            .invoke_extracted(
                file.as_str().into(),
                crate::transfer::amount(*len, *len, language).into(),
            )
            .to_string(),
        LogLine::Event(Event::DownloadStarted { kind }) => t
            .invoke_download_start(dependency_name(t, *kind))
            .to_string(),
        LogLine::Event(Event::Downloaded { kind, len }) => t
            .invoke_downloaded(
                dependency_name(t, *kind),
                crate::transfer::amount(*len, *len, language).into(),
            )
            .to_string(),
        LogLine::Event(Event::Dependency { kind, state }) => dependency_text(
            t,
            *kind,
            state,
            dependencies
                .iter()
                .find(|d| d.kind == *kind)
                .and_then(|d| d.required.as_deref()),
            language,
        )
        .to_string(),
        LogLine::Event(Event::Progress { detail, .. }) => {
            detail_text(t, detail, language).to_string()
        }
        LogLine::Event(Event::Warning {
            phase,
            plugin,
            technical,
        }) => t
            .invoke_warning(
                phase_text(t, *phase),
                (*plugin).into(),
                technical.as_str().into(),
            )
            .to_string(),
        LogLine::Event(Event::SystemTask { task, outcome }) => format!("{task}: {outcome}"),
        LogLine::Event(Event::UnknownOption(option)) => {
            t.invoke_unknown(option.as_str().into()).to_string()
        }
        LogLine::Failure { kind, technical } => format!("{}: {technical}", failure_text(t, *kind)),
        LogLine::Completed { exit_code } => t.invoke_completed(*exit_code).to_string(),
    }
}
