//! Self-copy releases the installed image before the temporary child removes it.
use snafu::{ResultExt, Snafu};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Snafu)]
pub(crate) enum Error {
    #[snafu(display("Cannot create temporary uninstaller directory"))]
    Temporary { source: io::Error },
    #[snafu(display("Cannot copy uninstaller to {}", path.display()))]
    Copy { path: PathBuf, source: io::Error },
    #[snafu(display("Cannot relaunch temporary uninstaller {}", path.display()))]
    Relaunch { path: PathBuf, source: io::Error },
    #[snafu(display("Cannot schedule cleanup for {}", path.display()))]
    Cleanup { path: PathBuf, source: io::Error },
}

pub(crate) fn relaunch(executable: &Path, original: &Path, raw: &str) -> Result<(), Error> {
    let dir = tempfile::Builder::new()
        .prefix("nyanpasu-uninstall-")
        .tempdir()
        .context(TemporarySnafu)?;
    let copy = dir.path().join("uninstall.exe");
    fs::copy(executable, &copy).context(CopySnafu { path: &copy })?;
    // Prefix the internal option: NSIS /D= must remain the final option and /ARGS
    // must retain its original quotes. Windows paths cannot contain a double quote.
    let child = Command::new(&copy)
        .raw_arg(format!(
            "--nyanpasu-uninstall-from \"{}\" {raw}",
            original.display()
        ))
        .env("NYANPASU_UNINSTALL_PARENT", std::process::id().to_string())
        .current_dir(dir.path())
        .creation_flags(0x08000000)
        .spawn()
        .context(RelaunchSnafu { path: &copy })?;
    let path = dir.keep();
    cleanup_after(child.id(), &copy, &path).context(CleanupSnafu { path: &copy })?;
    // Waiting here would keep the installed executable mapped during uninstall.
    Ok(())
}

fn literal(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}
fn cleanup_after(pid: u32, executable: &Path, directory: &Path) -> io::Result<()> {
    let powershell = PathBuf::from(
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("missing SystemRoot"))?,
    )
    .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    // One native PowerShell process, exact literal paths, no recursive deletion.
    // This also works for CurrentUser, where delete-on-reboot requires privileges.
    let script = format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; Remove-Item -LiteralPath {} -Force; Remove-Item -LiteralPath {}",
        literal(executable),
        literal(directory)
    );
    Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .creation_flags(0x08000000)
        .spawn()?;
    Ok(())
}
