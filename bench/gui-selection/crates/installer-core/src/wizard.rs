//! Toolkit-independent wizard state. Each PoC renders this state and forwards user actions and
//! worker events to it, so the PoCs differ only in how they bind state to controls.

use crate::{
    Page, Scope,
    cli::Args,
    elevation,
    install::{self, Event, Job, Outcome, Plan},
    text,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    WaitingForProcess,
    Running,
    Done,
    Cancelled,
    Failed(String),
}

/// What the toolkit must do after a wizard transition.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Close the window and end the process.
    Exit,
}

pub struct Wizard {
    pub args: Args,
    pub page: Page,
    pub target: String,
    pub scope: Scope,
    pub desktop_shortcut: bool,
    pub autostart: bool,
    pub launch_after: bool,
    pub done: u64,
    pub total: u64,
    pub current_file: String,
    pub status: Status,
    /// Error shown on the options page, e.g. a declined UAC prompt.
    pub error: Option<String>,
    job: Option<Job>,
}

impl Wizard {
    pub fn new(args: Args) -> Self {
        Self {
            page: args.page,
            target: args.target_dir().display().to_string(),
            scope: args.scope,
            desktop_shortcut: true,
            autostart: false,
            launch_after: true,
            done: 0,
            total: 0,
            current_file: String::new(),
            status: Status::Idle,
            error: None,
            job: None,
            args,
        }
    }

    pub fn is_update(&self) -> bool {
        self.args.update
    }

    /// Starts the job when the process was launched directly at the progress page.
    pub fn start_if_needed(&mut self, sink: impl Fn(Event) + Send + 'static) {
        if self.page == Page::Progress && self.job.is_none() {
            self.start(sink);
        }
    }

    pub fn next(&mut self) {
        if self.page == Page::Welcome {
            self.page = Page::Options;
        }
    }

    pub fn back(&mut self) {
        if self.page == Page::Options {
            self.page = Page::Welcome;
        }
    }

    pub fn set_scope(&mut self, scope: Scope) {
        if self.target == crate::default_install_dir(self.scope).display().to_string() {
            self.target = crate::default_install_dir(scope).display().to_string();
        }
        self.scope = scope;
    }

    /// The install button. All-users installs relaunch elevated and end this instance.
    pub fn install(&mut self, sink: impl Fn(Event) + Send + 'static) -> Effect {
        self.error = None;
        if self.scope == Scope::AllUsers && !elevation::is_elevated() {
            let args = self
                .args
                .elevated_continuation(self.target.as_ref(), self.scope);
            return match elevation::relaunch_elevated(&args) {
                Ok(()) => Effect::Exit,
                Err(e) => {
                    self.error = Some(format!("{}{e}", text::FAILED));
                    Effect::None
                }
            };
        }
        self.page = Page::Progress;
        self.start(sink);
        Effect::None
    }

    fn start(&mut self, sink: impl Fn(Event) + Send + 'static) {
        let mut plan = Plan::from_args(&self.args);
        plan.target = self.target.clone().into();
        self.status = Status::Running;
        self.job = Some(install::start(plan, sink));
    }

    pub fn cancel(&mut self) -> Effect {
        match &self.job {
            Some(job) if matches!(self.status, Status::Running | Status::WaitingForProcess) => {
                job.cancel();
                Effect::None
            }
            _ => Effect::Exit,
        }
    }

    pub fn handle(&mut self, event: Event) -> Effect {
        match event {
            Event::WaitingForProcess => self.status = Status::WaitingForProcess,
            Event::Progress { done, total, file } => {
                self.status = Status::Running;
                self.done = done;
                self.total = total;
                self.current_file = file;
            }
            Event::Finished(outcome) => {
                self.job = None;
                match outcome {
                    Outcome::Done if self.is_update() => return Effect::Exit,
                    Outcome::Done => {
                        self.status = Status::Done;
                        self.page = Page::Finish;
                    }
                    Outcome::Cancelled => {
                        self.status = Status::Cancelled;
                        return Effect::Exit;
                    }
                    Outcome::Failed(e) => self.status = Status::Failed(e),
                }
            }
        }
        Effect::None
    }

    /// The finish button.
    pub fn finish(&mut self) -> Effect {
        if self.launch_after {
            let exe = std::path::Path::new(&self.target).join("fake-app.exe");
            if exe.is_file() {
                let _ = elevation::spawn_unelevated(&exe, &[]);
            }
        }
        Effect::Exit
    }

    pub fn fraction(&self) -> f32 {
        Event::fraction(self.done, self.total.max(1))
    }

    pub fn progress_title(&self) -> &'static str {
        if self.is_update() {
            text::UPDATE_TITLE
        } else {
            text::PROGRESS_TITLE
        }
    }

    /// Single status line under the progress bar.
    pub fn progress_detail(&self) -> String {
        match &self.status {
            Status::WaitingForProcess => text::WAITING_FOR_APP.to_owned(),
            Status::Failed(e) => format!("{}{e}", text::FAILED),
            Status::Cancelled => text::CANCELLED.to_owned(),
            _ => format!(
                "{}  {}",
                text::progress_label(self.done, self.total),
                self.current_file
            ),
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self.status, Status::Failed(_))
    }
}
