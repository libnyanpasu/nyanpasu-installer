//! Command line shared by every PoC; see the plan §2 for the meaning of each option.

use std::path::PathBuf;

use crate::{Page, Scope};

#[derive(Clone, Debug)]
pub struct Args {
    pub page: Page,
    pub payload: Option<PathBuf>,
    pub target: Option<PathBuf>,
    pub scope: Scope,
    pub update: bool,
    pub wait_pid: Option<u32>,
    pub relaunch: Option<PathBuf>,
    pub elevated_child: bool,
    /// Extraction rate limit in MiB/s. Simulates decompression so the progress page stays visible.
    pub rate_mib: Option<u64>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            page: Page::Welcome,
            payload: None,
            target: None,
            scope: Scope::CurrentUser,
            update: false,
            wait_pid: None,
            relaunch: None,
            elevated_child: false,
            rate_mib: Some(16),
        }
    }
}

impl Args {
    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut parsed = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--page" => {
                    parsed.page = match args.next().as_deref() {
                        Some("options") => Page::Options,
                        Some("progress") => Page::Progress,
                        Some("finish") => Page::Finish,
                        _ => Page::Welcome,
                    }
                }
                "--payload" => parsed.payload = args.next().map(PathBuf::from),
                "--target" => parsed.target = args.next().map(PathBuf::from),
                "--all-users" => parsed.scope = Scope::AllUsers,
                "--update" => parsed.update = true,
                "--wait-pid" => parsed.wait_pid = args.next().and_then(|v| v.parse().ok()),
                "--relaunch" => parsed.relaunch = args.next().map(PathBuf::from),
                "--elevated-child" => parsed.elevated_child = true,
                "--rate-mib" => {
                    parsed.rate_mib = args.next().and_then(|v| v.parse().ok()).filter(|v| *v > 0)
                }
                "--no-rate-limit" => parsed.rate_mib = None,
                _ => {}
            }
        }
        if parsed.update {
            parsed.page = Page::Progress;
        }
        parsed
    }

    pub fn target_dir(&self) -> PathBuf {
        self.target
            .clone()
            .unwrap_or_else(|| crate::default_install_dir(self.scope))
    }

    /// Arguments for the elevated instance that continues an installation at the progress page.
    pub fn elevated_continuation(&self, target: &std::path::Path, scope: Scope) -> Vec<String> {
        let mut out = vec![
            "--elevated-child".to_owned(),
            "--page".to_owned(),
            "progress".to_owned(),
            "--target".to_owned(),
            target.display().to_string(),
        ];
        if scope == Scope::AllUsers {
            out.push("--all-users".to_owned());
        }
        if let Some(payload) = &self.payload {
            out.push("--payload".to_owned());
            out.push(payload.display().to_string());
        }
        match self.rate_mib {
            Some(rate) => out.extend(["--rate-mib".to_owned(), rate.to_string()]),
            None => out.push("--no-rate-limit".to_owned()),
        }
        out
    }
}
