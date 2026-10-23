#![cfg_attr(windows, windows_subsystem = "windows")]
//! A short-lived application with a Tauri bundle marker and observable handoff.
use std::{env, fs};

#[used]
static MARKER: [u8; 27] = *b"__TAURI_BUNDLE_TYPE_VAR_UNK";

fn main() {
    std::hint::black_box(&MARKER);
    let exe = env::current_exe().unwrap();
    let output = env::var_os("NYANPASU_E2E_APP_LOG")
        .map(Into::into)
        .unwrap_or_else(|| exe.with_file_name("fake-app.json"));
    #[cfg(windows)]
    let elevated = nyanpasu_installer_core::windows::is_elevated();
    #[cfg(not(windows))]
    let elevated = false;
    let record = serde_json::json!({
        "argv": env::args().skip(1).collect::<Vec<_>>(),
        "elevated": elevated,
        "cwd": env::current_dir().unwrap(),
        "executable": exe,
    });
    // Rename makes the observer see either no record or one complete JSON object.
    let temporary = output.with_extension("pending");
    fs::write(&temporary, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    fs::rename(temporary, output).unwrap();
}
