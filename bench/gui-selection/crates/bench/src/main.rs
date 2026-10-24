//! Measurement driver for the installer GUI PoCs. See
//! docs/plan/2026-10-16-installer-gui-poc-benchmark.md §4 for the metric definitions.
//!
//! Subcommands (each writes one JSON line per sample to `--out`):
//!
//! ```text
//! purge
//! gen-payload --out P [--files N] [--mib M] [--app fake-app.exe]
//! start    --candidate L=EXE... [--arg A]... [--candidate-arg L=A]... [--runs N] [--warmup K] [--settle-ms MS] [--probe content|screen]
//!          [--cold [--purge-cmd C]... [--gsudo-cache]] [--measure-ms MS]
//! runas    --candidate L=EXE... [--arg A]...
//! uia      --candidate L=EXE...
//! progress --candidate L=EXE... --payload P --work DIR [--runs N] [--rate-mib R]
//! handoff  --candidate L=EXE... --payload P --fake-app EXE --work DIR [--runs N] [--shutdown-ms MS]
//! ```

mod gpu;
mod observe;
mod process;
mod purge;
mod uia;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use installer_core::payload;
use serde_json::{Value, json};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL},
    },
};

use crate::observe::{Probe, ShowHook, Target};

mod clock {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

    pub fn now() -> i64 {
        let mut count = 0;
        unsafe {
            let _ = QueryPerformanceCounter(&mut count);
        }
        count
    }

    pub fn ms(from: i64, to: i64) -> f64 {
        let mut freq = 0;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
        }
        (to - from) as f64 * 1000.0 / freq as f64
    }
}

struct Opts {
    rest: Vec<(String, String)>,
    flags: Vec<String>,
}

impl Opts {
    fn parse(args: impl Iterator<Item = String>) -> Self {
        let (mut rest, mut flags) = (Vec::new(), Vec::new());
        let mut args = args.peekable();
        while let Some(arg) = args.next() {
            let Some(name) = arg.strip_prefix("--") else {
                continue;
            };
            match args.peek() {
                Some(next) if !next.starts_with("--") || name == "arg" => {
                    rest.push((name.to_owned(), args.next().unwrap()))
                }
                _ => flags.push(name.to_owned()),
            }
        }
        Self { rest, flags }
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.rest
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn all(&self, name: &str) -> Vec<String> {
        self.rest
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .collect()
    }
    fn num(&self, name: &str, default: u32) -> u32 {
        self.get(name)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
    fn probe(&self) -> Probe {
        if self.get("probe") == Some("screen") {
            Probe::Screen
        } else {
            Probe::Content
        }
    }
    fn candidates(&self) -> Vec<(String, PathBuf)> {
        self.all("candidate")
            .into_iter()
            .map(|c| {
                let (label, exe) = c.split_once('=').expect("--candidate LABEL=EXE");
                (label.to_owned(), absolute(exe))
            })
            .collect()
    }
    /// Arguments for one candidate only, after the shared `--arg`s.
    fn candidate_args(&self, label: &str) -> Vec<String> {
        self.all("candidate-arg")
            .into_iter()
            .filter_map(|c| {
                let (l, arg) = c.split_once('=').expect("--candidate-arg LABEL=ARG");
                (l == label).then(|| arg.to_owned())
            })
            .collect()
    }
}

/// Candidates start with their own directory as the working directory, so every path handed to
/// them must be absolute.
fn absolute(path: impl AsRef<Path>) -> PathBuf {
    std::path::absolute(path).expect("absolute path")
}

struct Output(fs::File);

impl Output {
    fn open(path: &str) -> Self {
        if let Some(parent) = Path::new(path).parent() {
            let _ = fs::create_dir_all(parent);
        }
        Self(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .expect("open --out"),
        )
    }
    fn write(&mut self, mut record: Value) {
        record["host_elevated"] = json!(installer_core::elevation::is_elevated());
        let line = record.to_string();
        println!("{line}");
        writeln!(self.0, "{line}").expect("write result");
    }
}

/// One observed launch: process start to window shown and to first sentinel frame.
struct Launch {
    child: process::Child,
    hwnd: Option<windows::Win32::Foundation::HWND>,
    t_show_ms: Option<f64>,
    t_frame_ms: Option<f64>,
}

fn launch(exe: &Path, args: &[String], timeout_ms: u32, probe: Probe) -> Launch {
    let t0 = clock::now();
    let child = process::spawn_suspended(exe, args).expect("spawn candidate");
    let hook = ShowHook::install(Target::Pid(child.pid));
    child.resume();
    let deadline = t0 + (clock::ms(0, 1).recip() * f64::from(timeout_ms)) as i64;
    let mut t_frame = None;
    while clock::now() < deadline {
        if observe::pump(1, Some(child.process)) {
            break; // exited early
        }
        if let Some((hwnd, _)) = hook.shown()
            && observe::sentinel_painted(hwnd, probe)
        {
            t_frame = Some(clock::now());
            break;
        }
    }
    let shown = hook.shown();
    Launch {
        hwnd: shown.map(|(h, _)| h),
        t_show_ms: shown.map(|(_, t)| clock::ms(t0, t)),
        t_frame_ms: t_frame.map(|t| clock::ms(t0, t)),
        child,
    }
}

fn settle(ms: u32, child: &process::Child) {
    let end = clock::now() + (clock::ms(0, 1).recip() * f64::from(ms)) as i64;
    while clock::now() < end {
        if observe::pump(10, Some(child.process)) {
            return;
        }
    }
}

fn purge_caches(opts: &Opts) {
    let command = opts.all("purge-cmd");
    let ok = if installer_core::elevation::is_elevated() {
        purge::purge().is_ok()
    } else if let Some((program, args)) = command.split_first() {
        Command::new(program)
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    };
    assert!(ok, "standby purge failed; run elevated or pass --purge-cmd");
}

fn cmd_start(opts: &Opts) {
    let candidates = opts.candidates();
    let args = opts.all("arg");
    let mut out = Output::open(opts.get("out").expect("--out"));
    let (runs, warmup) = (opts.num("runs", 20), opts.num("warmup", 2));
    let settle_ms = opts.num("settle-ms", 2000);
    let measure_ms = opts.num("measure-ms", 0);
    let timeout_ms = opts.num("timeout-ms", 30000);
    let cold = opts.flag("cold");
    let tag = opts.get("tag").unwrap_or("start");
    // Lets only this process use gsudo without a UAC prompt; the user approves once.
    let gsudo_cache = cold && opts.flag("gsudo-cache");
    if gsudo_cache {
        let pid = std::process::id().to_string();
        let status = Command::new("gsudo")
            .args(["cache", "on", "-p", &pid, "-d", "02:00:00"])
            .status();
        assert!(status.is_ok_and(|s| s.success()), "gsudo cache on failed");
    }
    for run in 0..warmup + runs {
        for (label, exe) in &candidates {
            if cold {
                purge_caches(opts);
            }
            let args = [args.clone(), opts.candidate_args(label)].concat();
            let l = launch(exe, &args, timeout_ms, opts.probe());
            let early_exit = l.child.exit_code();
            if l.t_frame_ms.is_some() {
                settle(settle_ms, &l.child);
            }
            let memory = process::memory(l.child.process);
            let cpu = process::cpu_ms(l.child.process);
            // After settling: CPU and GPU spent over a further window, e.g. while animating.
            let measured = (measure_ms > 0 && l.t_frame_ms.is_some()).then(|| {
                let sampler = gpu::Sampler::start(l.child.pid);
                settle(measure_ms, &l.child);
                json!({
                    "window_ms": measure_ms,
                    "cpu_ms": process::cpu_ms(l.child.process) - cpu,
                    "gpu": sampler.map(gpu::Sampler::finish),
                    "memory": process::memory(l.child.process),
                })
            });
            let end = l.child.close(l.hwnd, 3000);
            if run < warmup {
                continue;
            }
            out.write(json!({
                "tag": tag, "label": label, "run": run - warmup, "cold": cold,
                "probe": opts.get("probe").unwrap_or("content"),
                "t_show_ms": l.t_show_ms, "t_frame_ms": l.t_frame_ms,
                "memory": memory, "cpu_ms": cpu, "measured": measured, "end": end,
                "early_exit_code": early_exit.map(|c| format!("{c:#010x}")),
            }));
        }
    }
    if gsudo_cache {
        let _ = Command::new("gsudo").args(["cache", "off"]).status();
    }
}

/// U2: start each candidate through the UAC `runas` verb and check that the elevated instance
/// renders. Without a consent prompt (e.g. an elevated caller) this completes unattended.
fn cmd_runas(opts: &Opts) {
    let args = opts.all("arg");
    let mut out = Output::open(opts.get("out").expect("--out"));
    for (label, exe) in opts.candidates() {
        let t0 = clock::now();
        let result = process::spawn_runas(&exe, &args);
        let Ok(child) = result else {
            out.write(json!({ "tag": opts.get("tag").unwrap_or("runas"), "label": label, "error": format!("{:?}", result.err()) }));
            continue;
        };
        let hook = ShowHook::install(Target::Pid(child.pid));
        let mut t_frame = None;
        while clock::ms(t0, clock::now()) < 60_000.0 {
            if observe::pump(1, Some(child.process)) {
                break;
            }
            if let Some((hwnd, _)) = hook.shown()
                && observe::sentinel_painted(hwnd, opts.probe())
            {
                t_frame = Some(clock::ms(t0, clock::now()));
                break;
            }
        }
        let elevated = process::is_elevated(child.process);
        let early_exit = child.exit_code();
        let end = child.close(hook.shown().map(|(h, _)| h), 3000);
        out.write(json!({
            "tag": opts.get("tag").unwrap_or("runas"), "label": label, "t_frame_ms": t_frame, "child_elevated": elevated,
            "end": end, "early_exit_code": early_exit.map(|c| format!("{c:#010x}")),
        }));
    }
}

/// Native UI Automation view of each candidate's options page (plan §4.8).
fn cmd_uia(opts: &Opts) {
    let mut out = Output::open(opts.get("out").expect("--out"));
    for (label, exe) in opts.candidates() {
        let l = launch(
            &exe,
            &["--page".to_owned(), "options".to_owned()],
            30000,
            opts.probe(),
        );
        settle(1500, &l.child);
        let elements = l.hwnd.map(uia::elements).unwrap_or_default();
        l.child.close(l.hwnd, 3000);
        out.write(json!({ "tag": "uia", "label": label, "elements": elements }));
    }
}

fn file_count(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| {
                    if e.path().is_dir() {
                        file_count(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

fn cmd_progress(opts: &Opts) {
    let candidates = opts.candidates();
    let payload = absolute(opts.get("payload").expect("--payload"));
    let payload = payload.to_str().expect("utf-8 path");
    let work = absolute(opts.get("work").expect("--work"));
    let rate = opts.get("rate-mib").unwrap_or("32");
    let mut out = Output::open(opts.get("out").expect("--out"));
    for run in 0..opts.num("runs", 5) {
        for (label, exe) in &candidates {
            let target = work.join(format!("progress-{label}"));
            let _ = fs::remove_dir_all(&target);
            let args: Vec<String> = [
                "--update",
                "--payload",
                payload,
                "--target",
                &target.display().to_string(),
                "--rate-mib",
                rate,
            ]
            .map(str::to_owned)
            .to_vec();
            let l = launch(exe, &args, 30000, opts.probe());
            let t_frame = clock::now();
            let (mut peak_ws, mut peak_private) = (0f64, 0f64);
            while !l.child.wait(100) {
                let m = process::memory(l.child.process);
                peak_ws = peak_ws.max(m.working_set_mib);
                peak_private = peak_private.max(m.private_mib);
                if clock::ms(t_frame, clock::now()) > 60_000.0 {
                    break;
                }
            }
            let wall_ms = clock::ms(t_frame, clock::now());
            let exit = l.child.exit_code();
            let cpu = process::cpu_ms(l.child.process);
            let end = l.child.close(l.hwnd, 1000);
            out.write(json!({
                "tag": "progress", "label": label, "run": run, "rate_mib": rate,
                "t_frame_ms": l.t_frame_ms, "frame_to_exit_ms": wall_ms,
                "peak_working_set_mib": peak_ws, "peak_private_mib": peak_private,
                "cpu_ms": cpu, "exit_code": exit, "end": end, "files": file_count(&target),
            }));
        }
    }
}

fn read_log(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("fake-app.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn cmd_handoff(opts: &Opts) {
    let candidates = opts.candidates();
    let payload = absolute(opts.get("payload").expect("--payload"));
    let payload = payload.to_str().expect("utf-8 path");
    let fake_app = absolute(opts.get("fake-app").expect("--fake-app"));
    let work = absolute(opts.get("work").expect("--work"));
    let shutdown_ms = opts.get("shutdown-ms").unwrap_or("1000");
    let mut out = Output::open(opts.get("out").expect("--out"));
    for run in 0..opts.num("runs", 10) {
        for (label, installer) in &candidates {
            let dir = work.join(format!("handoff-{label}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let app = dir.join("fake-app.exe");
            fs::copy(&fake_app, &app).unwrap();
            fs::write(dir.join("version.txt"), "1").unwrap();
            let image = installer
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_ascii_lowercase();

            let hook = ShowHook::install(Target::ImageName(image));
            let app_child = process::spawn_suspended(
                &app,
                &[
                    "--handoff".to_owned(),
                    installer.display().to_string(),
                    payload.to_owned(),
                    shutdown_ms.to_owned(),
                ],
            )
            .expect("spawn fake app");
            app_child.resume();
            let start = clock::now();
            let (mut t_frame, mut responsive_ms) = (None, None);
            while clock::ms(start, clock::now()) < 30_000.0 {
                observe::pump(1, None);
                if let Some((hwnd, _)) = hook.shown()
                    && observe::sentinel_painted(hwnd, opts.probe())
                {
                    t_frame = Some(clock::now());
                    if app_child.exit_code().is_none() {
                        let before = clock::now();
                        let mut result = 0;
                        let ok = unsafe {
                            SendMessageTimeoutW(
                                hwnd,
                                WM_NULL,
                                WPARAM(0),
                                LPARAM(0),
                                SMTO_ABORTIFHUNG,
                                100,
                                Some(&mut result),
                            )
                        };
                        responsive_ms = (ok.0 != 0).then(|| clock::ms(before, clock::now()));
                    }
                    break;
                }
            }
            drop(hook);
            // Wait for the relaunched v2 application.
            let mut log = Vec::new();
            while clock::ms(start, clock::now()) < 60_000.0 {
                log = read_log(&dir);
                if log
                    .iter()
                    .any(|e| e["event"] == "start" && e["version"] == "2")
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let qpc = |event: &str, version: &str| {
                log.iter()
                    .find(|e| e["event"] == event && e["version"] == version)
                    .and_then(|e| e["qpc"].as_i64())
            };
            let spawn = qpc("spawn", "1");
            let exit = qpc("exit", "1");
            let v2 = qpc("start", "2");
            let since =
                |from: Option<i64>, to: Option<i64>| from.zip(to).map(|(a, b)| clock::ms(a, b));
            let v2_elevated = log
                .iter()
                .find(|e| e["event"] == "start" && e["version"] == "2")
                .and_then(|e| e["elevated"].as_bool());
            out.write(json!({
                "tag": opts.get("tag").unwrap_or("handoff"), "label": label, "run": run,
                "spawn_to_frame_ms": since(spawn, t_frame),
                "spawn_to_relaunch_ms": since(spawn, v2),
                "app_exit_to_relaunch_ms": since(exit, v2),
                "wait_responsive_ms": responsive_ms,
                "success": v2.is_some(),
                "relaunched_elevated": v2_elevated,
            }));
            // A failed update leaves the installer on its error page; do not let it linger.
            let _ = Command::new("taskkill")
                .args([
                    "/F",
                    "/IM",
                    &installer.file_name().unwrap().to_string_lossy(),
                ])
                .output();
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}

fn cmd_gen_payload(opts: &Opts) {
    let out = opts.get("out").expect("--out");
    let files = opts.num("files", 200) as usize;
    let total = u64::from(opts.num("mib", 64)) * 1024 * 1024;
    let mut entries = Vec::new();
    if let Some(app) = opts.get("app") {
        entries.push((
            "fake-app.exe".to_owned(),
            fs::read(app).expect("read --app"),
        ));
        entries.push(("version.txt".to_owned(), b"2".to_vec()));
    }
    let each = (total / files as u64) as usize;
    for i in 0..files {
        let dir = ["resources", "sidecar", "locales", "webview"][i % 4];
        entries.push((
            format!("{dir}/file-{i:04}.bin"),
            payload::filler(i as u64, each),
        ));
    }
    payload::write_payload(Path::new(out), &entries).expect("write payload");
    println!(
        "{out}: {} entries, {} bytes",
        entries.len(),
        fs::metadata(out).unwrap().len()
    );
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let opts = Opts::parse(args);
    match command.as_str() {
        "purge" => purge::purge().expect("purge standby list (requires administrator)"),
        "gen-payload" => cmd_gen_payload(&opts),
        "start" => cmd_start(&opts),
        "progress" => cmd_progress(&opts),
        "handoff" => cmd_handoff(&opts),
        "runas" => cmd_runas(&opts),
        "uia" => cmd_uia(&opts),
        _ => eprintln!("usage: bench <purge|gen-payload|start|progress|handoff> ..."),
    }
}
