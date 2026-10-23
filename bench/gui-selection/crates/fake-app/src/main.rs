#![windows_subsystem = "windows"]

//! Stand-in for the installed application in update-handoff measurements.
//!
//! Every start appends a JSON line to `fake-app.log` next to the executable with the
//! QueryPerformanceCounter value, the version from `version.txt` and whether it runs elevated.
//! `--handoff <installer> <payload> [shutdown-ms]` starts the installer in update mode, then exits
//! after the simulated shutdown delay.

use std::{env, fs, io::Write, path::Path, process::Command, thread, time::Duration};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(count: *mut i64) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn IsUserAnAdmin() -> i32;
}

fn qpc() -> i64 {
    let mut count = 0;
    unsafe { QueryPerformanceCounter(&mut count) };
    count
}

fn log(dir: &Path, event: &str, version: &str) {
    let line = format!(
        "{{\"event\":\"{event}\",\"pid\":{},\"version\":\"{version}\",\"elevated\":{},\"qpc\":{}}}\n",
        std::process::id(),
        unsafe { IsUserAnAdmin() } != 0,
        qpc()
    );
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("fake-app.log"))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

fn main() {
    let exe = env::current_exe().expect("current exe");
    let dir = exe.parent().expect("exe dir").to_path_buf();
    let version = fs::read_to_string(dir.join("version.txt")).map(|v| v.trim().to_owned());
    let version = version.unwrap_or_else(|_| "1".to_owned());
    log(&dir, "start", &version);

    let args: Vec<String> = env::args().skip(1).collect();
    if let [mode, installer, payload, rest @ ..] = args.as_slice()
        && mode == "--handoff"
    {
        let shutdown_ms = rest.first().and_then(|v| v.parse().ok()).unwrap_or(300);
        log(&dir, "spawn", &version);
        Command::new(installer)
            .args(["--update", "--no-rate-limit", "--wait-pid"])
            .arg(std::process::id().to_string())
            .arg("--relaunch")
            .arg(&exe)
            .arg("--target")
            .arg(&dir)
            .arg("--payload")
            .arg(payload)
            .spawn()
            .expect("spawn installer");
        thread::sleep(Duration::from_millis(shutdown_ms));
        log(&dir, "exit", &version);
    }
}
