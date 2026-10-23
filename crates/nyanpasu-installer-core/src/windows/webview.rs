use super::{WindowsCommands, WindowsRegistry, pc, wide};
use crate::{
    detect::{Hive, Registry, Value},
    model::WebViewMode,
    payload::Auxiliary,
    plugins::WebView,
};
use std::{fs, io};
use windows::{
    Win32::System::Com::{IBindStatusCallback, Urlmon::URLDownloadToFileW},
    core::{IUnknown, w},
};
/// A separate bounded payload reader supplies the embedded prerequisite before staging.
pub struct WindowsWebView {
    auxiliary: Box<dyn Auxiliary>,
}
impl WindowsWebView {
    pub fn new(auxiliary: Box<dyn Auxiliary>) -> Self {
        Self { auxiliary }
    }
}
impl WebView for WindowsWebView {
    fn installed(&mut self) -> io::Result<bool> {
        // Microsoft distribution guidance; 0.0.0.0 is not an installed runtime.
        let key = r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        for hive in [Hive::LocalMachine32, Hive::LocalMachine, Hive::CurrentUser] {
            if let Some(values) = WindowsRegistry.read_key(hive, key)?
                && let Some(Value::String(version)) = values.get("pv")
                && !version.is_empty()
                && version != "0.0.0.0"
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn install(&mut self, mode: &WebViewMode) -> io::Result<()> {
        use crate::plugins::{Commands, RunAs};
        if *mode == WebViewMode::Fixed {
            return Ok(());
        }
        let dir = tempfile::Builder::new()
            .prefix("nyanpasu-webview-")
            .tempdir()?;
        let path = dir.path().join("MicrosoftEdgeWebview2Setup.exe");
        match mode {
            WebViewMode::Embed => {
                let bytes = self
                    .auxiliary
                    .read(nyanpasu_installer_format::EntryKind::WebView2Bootstrapper)?
                    .ok_or_else(|| io::Error::other("missing WebView2 bootstrapper"))?;
                fs::write(&path, bytes)?;
            }
            WebViewMode::Download => unsafe {
                URLDownloadToFileW(
                    None::<&IUnknown>,
                    w!("https://go.microsoft.com/fwlink/p/?LinkId=2124703"),
                    pc(&wide(&path)),
                    0,
                    None::<&IBindStatusCallback>,
                )
            }
            .map_err(io::Error::other)?,
            WebViewMode::Fixed => unreachable!(),
        }
        let code = WindowsCommands.run(&path, &["/silent", "/install"], RunAs::Current)?;
        if code != 0 {
            return Err(io::Error::other(format!(
                "WebView2 bootstrapper exited with {code}"
            )));
        }
        Ok(())
    }
}
