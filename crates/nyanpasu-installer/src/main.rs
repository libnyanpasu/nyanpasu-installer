//! Installer, updater and uninstaller composition root.
#![cfg_attr(windows, windows_subsystem = "windows")]
mod command_line;
#[cfg(windows)]
mod image;
#[cfg(windows)]
mod self_copy;
#[cfg(windows)]
mod startup;

nyanpasu_installer_format::embed_placeholder!(PAYLOAD_LOCATOR);

fn main() {
    std::hint::black_box(&PAYLOAD_LOCATOR);
    #[cfg(windows)]
    {
        let code = match startup::run() {
            Ok(code) => code,
            Err(error) => {
                nyanpasu_installer_core::windows::attach_console();
                eprintln!("{}", snafu::Report::from_error(error));
                1
            }
        };
        std::process::exit(code);
    }
    #[cfg(not(windows))]
    {
        eprintln!("The installer executable requires Windows.");
        std::process::exit(1);
    }
}
